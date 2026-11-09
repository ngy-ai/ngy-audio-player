//! 按「选区 + 增益 + 淡入淡出 + 峰值归一化」把一条曲目导出成 16 bit WAV。
//!
//! 编辑在这里是**非破坏性**的：源文件不动，处理只发生在导出这一遍。
//! 这里只处理「一条曲目的一段」；多轨工程与工程文件在 `ngy-daw` 里，
//! 那边的离线渲染通过 [`WavSink`] 复用本模块的写盘逻辑。
//!
//! 采样率保持源文件不变（和 `convert` 的 WAV 路径一致），只做增益、淡入淡出
//! 与量化。归一化需要知道峰值，所以要多解一遍——只在勾了归一化时发生。

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::convert::write_header;
use crate::decode;
use crate::decode::ffmpeg;
use crate::meta::TimeWindow;
use crate::spectral::EditSet;

const CHANNELS: u16 = 2;
const BITS: u16 = 16;
const FRAME_BYTES: u64 = (CHANNELS as u64) * (BITS as u64) / 8;

/// WAV 导出的位深。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BitDepth {
    #[default]
    Bits16,
    /// 母带常用：16 bit 的量化底噪在安静段听得出来。
    Bits24,
}

impl BitDepth {
    pub const ALL: [Self; 2] = [Self::Bits16, Self::Bits24];

    pub fn bits(self) -> u16 {
        match self {
            Self::Bits16 => 16,
            Self::Bits24 => 24,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bits16 => "16 bit",
            Self::Bits24 => "24 bit",
        }
    }

    /// 一帧（2 声道）占的字节数。
    pub fn frame_bytes(self) -> u64 {
        (CHANNELS as u64) * u64::from(self.bits()) / 8
    }
}

/// 可选的编码码率（kbps）。只对按码率编码的格式（AAC / Opus）有意义。
pub const BITRATES: [u16; 3] = [128, 192, 256];

/// 默认码率。192 kbps 在 AAC / Opus 上都是「听不出明显损失」的常用档。
pub const DEFAULT_BITRATE: u16 = 192;

/// 导出目标格式。
///
/// WAV 由本程序直接写；其余格式交给系统 ffmpeg 编码——自己实现 FLAC / MP3
/// 编码器是另一个量级的工程，而 ffmpeg 已经是本项目的可选依赖。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportFormat {
    #[default]
    Wav,
    Flac,
    Mp3,
    Ogg,
    Aac,
    Opus,
}

impl ExportFormat {
    pub const ALL: [Self; 6] = [
        Self::Wav,
        Self::Flac,
        Self::Mp3,
        Self::Ogg,
        Self::Aac,
        Self::Opus,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
            Self::Ogg => "OGG",
            Self::Aac => "AAC",
            Self::Opus => "OPUS",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
            Self::Ogg => "ogg",
            Self::Aac => "aac",
            Self::Opus => "opus",
        }
    }

    /// 需要的 ffmpeg 编码器。WAV 不需要外部编码器。
    pub fn encoder(self) -> Option<&'static str> {
        match self {
            Self::Wav => None,
            Self::Flac => Some("flac"),
            Self::Mp3 => Some("libmp3lame"),
            Self::Ogg => Some("libvorbis"),
            Self::Aac => Some("aac"),
            Self::Opus => Some("libopus"),
        }
    }

    /// 这个格式是不是靠码率（而不是质量档 / 无损）决定体积。
    ///
    /// MP3 也在这里：播客预设要明确的 192 kbps，VBR 质量档给不出这个保证。
    pub fn uses_bitrate(self) -> bool {
        matches!(self, Self::Mp3 | Self::Aac | Self::Opus)
    }

    /// 这台机器现在能不能导出这个格式。
    pub fn available(self) -> bool {
        match self.encoder() {
            None => true,
            Some(encoder) => ffmpeg::available() && ffmpeg::has_encoder(encoder),
        }
    }

    /// 交给 ffmpeg 的编码参数。`encode` 模块的流式编码器也用它，保持两边一致。
    ///
    /// `bitrate_kbps` 只在 [`Self::uses_bitrate`] 的格式上生效，其余格式忽略它。
    pub(crate) fn codec_args(self, bitrate_kbps: u16) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Self::Wav => Vec::new(),
            Self::Flac => ["-c:a", "flac", "-compression_level", "5"]
                .map(str::to_string)
                .to_vec(),
            Self::Mp3 => ["-c:a", "libmp3lame"].map(str::to_string).to_vec(),
            // Ogg 的页头带一个随机 bitstream 序列号，同一份输入编两次字节就不同了。
            // `bitexact` 让它用固定值，导出才能复现（同一工程两次导出结果一致）。
            Self::Ogg => ["-c:a", "libvorbis", "-q:a", "6", "-fflags", "+bitexact"]
                .map(str::to_string)
                .to_vec(),
            Self::Aac => vec!["-c:a".into(), "aac".into()],
            Self::Opus => vec!["-c:a".into(), "libopus".into()],
        };
        if self.uses_bitrate() {
            // 设置文件是可以手改的，别让一个离谱的数字变成 ffmpeg 的报错。
            args.push("-b:a".into());
            args.push(format!("{}k", bitrate_kbps.clamp(64, 512)));
        }
        args
    }
}

/// 一次导出的参数。
#[derive(Clone, Debug)]
pub struct ExportPlan {
    pub source: PathBuf,
    /// 只导出这一段。`None` 表示整首。
    pub window: Option<TimeWindow>,
    /// 源曲目时长。缺省时导出前先数一遍帧数（淡出要用到总长）。
    pub duration: Option<Duration>,
    pub gain_db: f32,
    /// 淡入时长（秒）。
    pub fade_in: f32,
    /// 淡出时长（秒），从选区末尾往前算。
    pub fade_out: f32,
    /// 把峰值归一化到 `target_peak_db`。
    pub normalize: bool,
    pub target_peak_db: f32,
    pub format: ExportFormat,
    pub output: PathBuf,
    /// 频谱修复的结果。按帧号贴在解码出来的 PCM 上，再走增益 / 淡入淡出。
    pub edits: EditSet,
}

/// 导出到 `plan.output`。非 WAV 先写成临时 WAV，再交给 ffmpeg 编码。
/// `progress` 收到 0..1 的比例（只覆盖写 WAV 那一段）。
pub fn export(
    plan: &ExportPlan,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    if plan.format == ExportFormat::Wav {
        return export_wav(plan, cancel, progress);
    }

    // 先查编码器：缺了要立刻说，别白渲染一遍再失败。
    if !plan.format.available() {
        let encoder = plan.format.encoder().unwrap_or("编码器");
        bail!(
            "导出 {} 需要 ffmpeg 带 {encoder} 编码器；没装 ffmpeg 时只能用 WAV",
            plan.format.label()
        );
    }

    // 中间文件放临时目录：导出失败、被取消都要删掉，别在用户目录里留垃圾。
    let temp = std::env::temp_dir().join(format!(
        "ngy-export-{}-{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let wav_plan = ExportPlan {
        format: ExportFormat::Wav,
        output: temp.clone(),
        ..plan.clone()
    };
    let written = export_wav(&wav_plan, cancel, progress);
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }

    let encoded = transcode(&temp, plan.format, DEFAULT_BITRATE, &plan.output);
    let _ = std::fs::remove_file(&temp);
    encoded
}

/// 把一个已经写好的 WAV 转成 `format`。WAV 不用转，直接返回。
///
/// `bitrate_kbps` 只对 AAC / Opus 生效，其余格式忽略。
/// ffmpeg 失败时顺手删掉 `output`：留一个打不开的文件，用户会以为导出成功了。
pub fn transcode(
    wav: &Path,
    format: ExportFormat,
    bitrate_kbps: u16,
    output: &Path,
) -> anyhow::Result<()> {
    if format == ExportFormat::Wav {
        return Ok(());
    }
    if !format.available() {
        let encoder = format.encoder().unwrap_or("编码器");
        bail!(
            "导出 {} 需要 ffmpeg 带 {encoder} 编码器；没装 ffmpeg 时只能用 WAV",
            format.label()
        );
    }
    let exe = ffmpeg::ffmpeg_path().context("未找到系统 ffmpeg")?;

    let mut command = ffmpeg::command(exe);
    command
        .args(["-y", "-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(wav)
        .args(format.codec_args(bitrate_kbps))
        .arg(output);
    let status = command
        .status()
        .inspect_err(|_| {
            let _ = std::fs::remove_file(output);
        })
        .context("启动 ffmpeg 失败")?;
    if !status.success() {
        let _ = std::fs::remove_file(output);
        bail!("ffmpeg 编码失败（退出码 {status}）");
    }
    Ok(())
}

/// 流式写立体声 WAV：先写占位头，边算边写，`finish` 时回填长度。
///
/// 给离线渲染用——整首工程先在内存里攒成 `Vec<f32>` 再写，长工程会白吃几百 MB。
pub struct WavSink {
    path: PathBuf,
    writer: BufWriter<File>,
    rate: u32,
    depth: BitDepth,
    frames: u64,
    /// 抖动噪声源。`None` 表示这一路不加抖动（24 bit 默认如此）。
    noise: Option<Xorshift32>,
}

/// 固定种子的 xorshift32：同一份工程导出两次必须逐字节相同，
/// 所以不能用系统随机数。
struct Xorshift32(u32);

impl Xorshift32 {
    fn new() -> Self {
        Self(0x9E37_79B9)
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// 均匀分布在 `[0, 1)`。
    fn uniform(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / 16_777_216.0
    }
}

/// 一个量化步长对应多少「1.0 满刻度」。
fn lsb(depth: BitDepth) -> f32 {
    match depth {
        BitDepth::Bits16 => 1.0 / 32_768.0,
        BitDepth::Bits24 => 1.0 / 8_388_608.0,
    }
}

impl WavSink {
    pub fn create(path: impl Into<PathBuf>, rate: u32, depth: BitDepth) -> anyhow::Result<Self> {
        let path = path.into();
        let file =
            File::create(&path).with_context(|| format!("创建文件失败：{}", path.display()))?;
        let mut writer = BufWriter::new(file);
        let rate = rate.max(1);
        write_header(&mut writer, rate, 0, depth.bits()).context("写入 WAV 头失败")?;
        Ok(Self {
            path,
            writer,
            rate,
            // 16 bit 的量化底噪听得出来，默认就加抖动；24 bit 底噪本来就低，默认不加。
            noise: (depth == BitDepth::Bits16).then(Xorshift32::new),
            depth,
            frames: 0,
        })
    }

    /// 显式指定要不要抖动。24 bit 想开就开，16 bit 想关也能关。
    pub fn with_dither(mut self, on: bool) -> Self {
        self.noise = on.then(Xorshift32::new);
        self
    }

    /// 追加一段交错 `f32` 样本，长度不限，按帧对齐。
    pub fn write(&mut self, samples: &[f32]) -> anyhow::Result<()> {
        let depth = self.depth;
        let step = lsb(depth);
        let mut bytes = Vec::with_capacity(samples.len() * usize::from(depth.bits()) / 8);
        for sample in samples {
            // TPDF：两个均匀随机数相减，幅度在 ±1 个量化步长内。
            // 只在最终量化前加这一次——中间处理链上加会越叠越大。
            //
            // 数字静音保持为 0：给「本来就没有信号」的样本加抖动，只会把全零的
            // 静音轨变成 ±1 LSB 的噪声，也破坏「静音导出全零」这条约定。
            let value = match self.noise.as_mut() {
                Some(noise) if *sample != 0.0 => {
                    *sample + (noise.uniform() - noise.uniform()) * step
                }
                _ => *sample,
            };
            push_sample(&mut bytes, value, depth);
        }
        self.writer.write_all(&bytes).context("写入 WAV 数据失败")?;
        self.frames += (samples.len() / 2) as u64;
        if self.frames * depth.frame_bytes() > u32::MAX as u64 {
            anyhow::bail!("结果超过 4 GB，超出 WAV 能表示的长度");
        }
        Ok(())
    }

    /// 回填长度并落盘。
    pub fn finish(mut self) -> anyhow::Result<()> {
        self.writer.flush().context("写入 WAV 数据失败")?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|error| error.into_error())?;
        file.seek(SeekFrom::Start(0)).context("回填 WAV 头失败")?;
        let data_len = (self.frames * self.depth.frame_bytes()) as u32;
        write_header(&mut file, self.rate, data_len, self.depth.bits())
            .context("回填 WAV 头失败")?;
        file.flush().context("写入 WAV 数据失败")?;
        Ok(())
    }

    /// 放弃这次导出：关掉文件并删掉半截结果。
    pub fn abort(self) {
        let path = self.path;
        drop(self.writer);
        let _ = std::fs::remove_file(path);
    }
}

/// 标准 PCM 头的字节数，与 `convert::write_header` 写出的形状一致。
const WAV_HEADER_LEN: u64 = 44;

/// 修一个「头里长度还是占位 0」的 WAV：按文件实际字节数回填头，交回真实帧数。
///
/// 录音写盘线程只在正常收尾时回填头；进程被杀时头里写的还是 0，文件却已经有了
/// 大半段音频。解码器相信头里的长度，这段素材就会当成空的。恢复入口拿到帧数后
/// 直接按它登记片段，所以顺手把头修好，别让用户看到一条播不响的片段。
///
/// 只认本模块写出的 16/24 bit 立体声 44 字节头：别的容器（或别的采样格式）交给
/// 用户自己处理，不去猜结构。
pub fn repair_wav(path: &Path) -> anyhow::Result<u64> {
    // 要回填头，所以必须同时拿写权限：只读打开在 Windows 上会直接拒绝。
    let mut file = File::options()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("打开 WAV 失败：{}", path.display()))?;
    let mut head = [0u8; WAV_HEADER_LEN as usize];
    file.read_exact(&mut head).context("读取 WAV 头失败")?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" || &head[12..16] != b"fmt " {
        bail!("不是标准 PCM WAV：{}", path.display());
    }
    let channels = u16::from_le_bytes([head[22], head[23]]);
    let rate = u32::from_le_bytes([head[24], head[25], head[26], head[27]]);
    let bits = u16::from_le_bytes([head[34], head[35]]);
    if channels != CHANNELS || (bits != 16 && bits != 24) {
        bail!("只支持 16/24 bit 立体声 WAV（实际 {channels} 声道 {bits} bit）");
    }

    let block_align = u64::from(channels) * u64::from(bits.div_ceil(8));
    let total = file.metadata().context("读取 WAV 大小失败")?.len();
    // 写了但没来的及被 OS 刷下去的那一截不算：按整帧截断，头才能和文件对得上。
    let data_len = total.saturating_sub(WAV_HEADER_LEN) / block_align * block_align;
    if data_len > u64::from(u32::MAX) {
        bail!("录音超过 4 GB，超出 WAV 能表示的长度");
    }
    file.seek(SeekFrom::Start(0)).context("回填 WAV 头失败")?;
    write_header(&mut file, rate, data_len as u32, bits).context("回填 WAV 头失败")?;
    file.flush().context("回填 WAV 头失败")?;
    Ok(data_len / block_align)
}

/// 写 16 bit WAV。`progress` 收到 0..1 的比例。
pub fn export_wav(
    plan: &ExportPlan,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    let rate = decode::open_range(&plan.source, 48_000, plan.window)?
        .spec()
        .rate
        .max(1);

    // 总帧数：淡出要按它算位置。
    let total_frames = match plan.duration.filter(|duration| !duration.is_zero()) {
        Some(duration) => (duration.as_secs_f64() * rate as f64).round() as u64,
        None => count_frames(plan, cancel)?,
    };
    if total_frames == 0 {
        bail!("选中的区间是空的，没有可导出的内容");
    }

    let gain = if plan.normalize {
        let peak = peak_amplitude(plan, cancel)?;
        if peak <= 0.0 {
            1.0
        } else {
            let target = 10f32.powf(plan.target_peak_db.clamp(-60.0, 0.0) / 20.0);
            let factor = target / peak;
            10f32.powf(plan.gain_db.clamp(-60.0, 24.0) / 20.0) * factor.clamp(0.0, 64.0)
        }
    } else {
        10f32.powf(plan.gain_db.clamp(-60.0, 24.0) / 20.0)
    };

    let fade_in_frames = (plan.fade_in.max(0.0) * rate as f32) as u64;
    let fade_out_frames = (plan.fade_out.max(0.0) * rate as f32) as u64;
    // 编辑的帧号以曲目时间窗起点为准；这段解码从 `plan.window` 开始，先换算偏移。
    let edit_shift = plan
        .edits
        .shift(plan.window.map(|window| window.start).unwrap_or_default());

    let file = File::create(&plan.output)
        .with_context(|| format!("创建文件失败：{}", plan.output.display()))?;
    let mut writer = BufWriter::new(file);
    write_header(&mut writer, rate, 0, BITS).context("写入 WAV 头失败")?;

    let mut decoder = decode::open_range(&plan.source, 48_000, plan.window)?;
    let mut frames: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            // 半截文件没有用，删掉，别让用户以为导出成功了。
            drop(writer);
            let _ = std::fs::remove_file(&plan.output);
            bail!("已取消");
        }
        let Some(mut chunk) = decoder.next_chunk()? else {
            break;
        };
        if !plan.edits.is_empty() {
            plan.edits.apply(edit_shift + frames as i64, &mut chunk);
        }

        let mut bytes = Vec::with_capacity(chunk.len() * 2);
        for frame in chunk.chunks_exact(2) {
            let fade = fade_factor(frames, total_frames, fade_in_frames, fade_out_frames);
            let left = frame[0] * gain * fade;
            let right = frame[1] * gain * fade;
            bytes.extend_from_slice(&quantize(left));
            bytes.extend_from_slice(&quantize(right));
            frames += 1;
        }
        writer.write_all(&bytes).context("写入 WAV 数据失败")?;

        if frames * FRAME_BYTES > u32::MAX as u64 {
            drop(writer);
            let _ = std::fs::remove_file(&plan.output);
            // 中间容器也是 WAV，所以非 WAV 导出同样卡在这个上限。
            bail!("结果超过 4 GB，超出 WAV 能表示的长度");
        }
        progress((frames as f32 / total_frames as f32).clamp(0.0, 1.0));
    }

    writer.flush().context("写入 WAV 数据失败")?;
    let mut file = writer.into_inner().map_err(|error| error.into_error())?;
    file.seek(SeekFrom::Start(0)).context("回填 WAV 头失败")?;
    write_header(&mut file, rate, (frames * FRAME_BYTES) as u32, BITS)
        .context("回填 WAV 头失败")?;
    file.flush().context("写入 WAV 数据失败")?;
    progress(1.0);
    Ok(())
}

fn quantize(sample: f32) -> [u8; 2] {
    let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
    value.to_le_bytes()
}

/// 按位深把一个样本压成小端字节。
fn push_sample(bytes: &mut Vec<u8>, sample: f32, depth: BitDepth) {
    match depth {
        BitDepth::Bits16 => bytes.extend_from_slice(&quantize(sample)),
        BitDepth::Bits24 => {
            let value = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            // 24 bit 就是 i32 的低三个字节，小端顺序下直接取前三个。
            bytes.extend_from_slice(&value.to_le_bytes()[..3]);
        }
    }
}

/// 淡入 / 淡出系数。两端同时生效时取更小的那个，交叉处不会叠成台阶。
fn fade_factor(position: u64, total: u64, fade_in: u64, fade_out: u64) -> f32 {
    let mut factor = 1.0f32;
    if fade_in > 0 && position < fade_in {
        factor = factor.min(position as f32 / fade_in as f32);
    }
    if fade_out > 0 {
        let remaining = total.saturating_sub(position);
        if remaining < fade_out {
            factor = factor.min(remaining as f32 / fade_out as f32);
        }
    }
    factor.clamp(0.0, 1.0)
}

/// 解码一遍数帧。只有拿不到时长时才走。
fn count_frames(plan: &ExportPlan, cancel: &AtomicBool) -> anyhow::Result<u64> {
    let mut decoder = decode::open_range(&plan.source, 48_000, plan.window)?;
    let mut frames = 0u64;
    while let Some(chunk) = decoder.next_chunk()? {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        frames += (chunk.len() / 2) as u64;
    }
    Ok(frames)
}

/// 解码一遍找峰值（原始素材，不含增益）。
///
/// 要先贴回频谱编辑：修复把一段杂音换掉之后，真正的峰值在别处，拿原曲的峰值
/// 去归一化会把结果整体压低。
fn peak_amplitude(plan: &ExportPlan, cancel: &AtomicBool) -> anyhow::Result<f32> {
    let mut decoder = decode::open_range(&plan.source, 48_000, plan.window)?;
    let shift = plan
        .edits
        .shift(plan.window.map(|window| window.start).unwrap_or_default());
    let mut peak = 0.0f32;
    let mut frames = 0i64;
    while let Some(mut chunk) = decoder.next_chunk()? {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        plan.edits.apply(shift + frames, &mut chunk);
        frames += (chunk.len() / 2) as i64;
        for sample in chunk {
            peak = peak.max(sample.abs());
        }
    }
    Ok(peak)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn sample(name: &str) -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        path.is_file().then_some(path)
    }

    fn decode_all(path: &Path) -> Vec<f32> {
        let mut decoder = decode::open(path, 48_000).unwrap();
        let mut out = Vec::new();
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            out.extend_from_slice(&chunk);
        }
        out
    }

    #[test]
    fn fade_in_starts_from_silence() {
        assert_eq!(fade_factor(0, 100, 10, 0), 0.0);
        assert!((fade_factor(5, 100, 10, 0) - 0.5).abs() < 1e-6);
        assert_eq!(fade_factor(50, 100, 10, 0), 1.0);
    }

    #[test]
    fn fade_out_ends_at_silence() {
        assert_eq!(fade_factor(99, 100, 0, 10), 0.1);
        assert_eq!(fade_factor(100, 100, 0, 10), 0.0);
        assert_eq!(fade_factor(10, 100, 0, 10), 1.0);
    }

    #[test]
    fn bitrate_args_only_apply_to_bitrate_formats() {
        let aac = ExportFormat::Aac.codec_args(192);
        assert!(aac.iter().any(|arg| arg == "-b:a"), "{aac:?}");
        assert!(aac.iter().any(|arg| arg == "192k"), "{aac:?}");

        // 设置文件是可以手改的，离谱的数字要夹回合理范围再交给 ffmpeg。
        let opus = ExportFormat::Opus.codec_args(9_999);
        assert!(opus.iter().any(|arg| arg == "512k"), "{opus:?}");

        let mp3 = ExportFormat::Mp3.codec_args(192);
        assert!(mp3.iter().any(|arg| arg == "192k"), "{mp3:?}");

        // 无损与质量档的格式不该带上码率参数。
        for target in [ExportFormat::Flac, ExportFormat::Ogg] {
            let args = target.codec_args(192);
            assert!(
                !args.iter().any(|arg| arg == "-b:a"),
                "{target:?}: {args:?}"
            );
        }
    }

    #[test]
    fn every_export_format_has_a_distinct_extension() {
        let mut extensions: Vec<&str> = ExportFormat::ALL
            .iter()
            .map(|target| target.extension())
            .collect();
        let count = extensions.len();
        extensions.sort_unstable();
        extensions.dedup();
        assert_eq!(extensions.len(), count, "导出格式的扩展名撞了");
    }

    #[test]
    fn dither_keeps_digital_silence_silent() {
        // 分轨导出靠这条：静音轨的文件要逐样本为 0，而不是 ±1 LSB 的噪声。
        let path =
            std::env::temp_dir().join(format!("ngy-export-silence-{}.wav", std::process::id()));
        let mut sink = WavSink::create(&path, 48_000, BitDepth::Bits16)
            .unwrap()
            .with_dither(true);
        sink.write(&vec![0.0; 960]).unwrap();
        sink.finish().unwrap();

        let samples = decode_all(&path);
        assert!(
            samples.iter().all(|sample| *sample == 0.0),
            "静音不该被抖动填成噪声"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn export_applies_gain_and_fades() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output =
            std::env::temp_dir().join(format!("ngy-export-{}-{}.wav", std::process::id(), "gain"));
        let plan = ExportPlan {
            source,
            window: None,
            duration: Some(Duration::from_millis(1200)),
            gain_db: 0.0,
            fade_in: 0.2,
            fade_out: 0.2,
            normalize: true,
            target_peak_db: -3.0,
            format: ExportFormat::Wav,
            output: output.clone(),
            edits: EditSet::default(),
        };
        export_wav(&plan, &AtomicBool::new(false), |_| {}).unwrap();

        let samples = decode_all(&output);
        assert!(samples.len() > 1_000, "导出的文件是空的");
        // 开头 20ms 应该接近静音，中间应该接近 -3 dBFS。
        assert!(samples[..100].iter().all(|sample| sample.abs() < 0.1));
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(
            (peak - 0.708).abs() < 0.05,
            "归一化后峰值应约 -3 dBFS：{peak}"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn cancel_leaves_no_partial_file() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = std::env::temp_dir().join(format!(
            "ngy-export-{}-{}.wav",
            std::process::id(),
            "cancel"
        ));
        let plan = ExportPlan {
            source,
            window: None,
            duration: Some(Duration::from_millis(1200)),
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            normalize: false,
            target_peak_db: -1.0,
            format: ExportFormat::Wav,
            output: output.clone(),
            edits: EditSet::default(),
        };
        let cancel = AtomicBool::new(true);
        assert!(export_wav(&plan, &cancel, |_| {}).is_err());
        assert!(!output.exists(), "取消后不该留下半截文件");
    }

    #[test]
    fn repair_wav_rebuilds_the_length_of_a_crashed_take() {
        let path =
            std::env::temp_dir().join(format!("ngy-export-repair-{}.wav", std::process::id()));
        {
            let mut sink = WavSink::create(&path, 48_000, BitDepth::Bits24).unwrap();
            // 4 帧：不调 finish 就离开作用域，头里的长度留在占位 0，
            // 和进程被杀时留下的半截录音一模一样。
            sink.write(&[0.25; 8]).unwrap();
        }
        assert_eq!(repair_wav(&path).unwrap(), 4, "按文件字节数应能算出 4 帧");

        let bytes = std::fs::read(&path).unwrap();
        let data_len = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
        assert_eq!(data_len, 4 * 6, "24 bit 立体声每帧 6 字节");

        // 修好头以后解码器才认这段素材。
        let samples = decode_all(&path);
        assert_eq!(samples.len(), 8, "4 帧立体声 = 8 个交错样本");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn repair_wav_rejects_files_it_did_not_write() {
        let path =
            std::env::temp_dir().join(format!("ngy-export-broken-{}.wav", std::process::id()));
        std::fs::write(&path, b"not a wav at all, just bytes").unwrap();
        assert!(repair_wav(&path).is_err(), "不是 44 字节 PCM 头就要报错");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn flac_export_goes_through_ffmpeg() {
        if !ExportFormat::Flac.available() {
            eprintln!("跳过：本机 ffmpeg 没有 flac 编码器");
            return;
        }
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output =
            std::env::temp_dir().join(format!("ngy-export-{}-{}.flac", std::process::id(), "flac"));
        let plan = ExportPlan {
            source,
            window: None,
            duration: Some(Duration::from_millis(1200)),
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            normalize: false,
            target_peak_db: -1.0,
            format: ExportFormat::Flac,
            output: output.clone(),
            edits: EditSet::default(),
        };
        export(&plan, &AtomicBool::new(false), |_| {}).unwrap();

        let bytes = std::fs::read(&output).unwrap();
        assert!(bytes.len() > 1_000, "导出的 FLAC 太小");
        assert_eq!(&bytes[..4], b"fLaC", "不是 FLAC 文件");
        let _ = std::fs::remove_file(&output);
    }
}
