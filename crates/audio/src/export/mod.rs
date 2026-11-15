//! 按「选区 + 增益 + 淡入淡出 + 峰值归一化」把一条曲目导出成 16 bit WAV。
//!
//! 编辑在这里是**非破坏性**的：源文件不动，处理只发生在导出这一遍。
//! 这里只处理「一条曲目的一段」；多轨工程与工程文件在 `ngy-daw` 里，
//! 那边的离线渲染通过 [`WavSink`] 复用本模块的写盘逻辑。
//!
//! 采样率保持源文件不变（和 `convert` 的 WAV 路径一致），只做增益、淡入淡出
//! 与量化。归一化需要知道峰值，所以要多解一遍——只在勾了归一化时发生。
//!
//! 按职责拆成几块：格式表与位深在 `format`，流式写盘在 `wav_sink`（离线渲染也用它），
//! 本文件只剩「读源、处理、写目标」这条流程与它的两个辅助扫描。

mod format;
#[cfg(test)]
mod tests;
mod wav_sink;

pub use format::{BITRATES, BitDepth, DEFAULT_BITRATE, ExportFormat};
pub use wav_sink::WavSink;

use wav_sink::quantize;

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

pub(super) const CHANNELS: u16 = 2;
const BITS: u16 = 16;
const FRAME_BYTES: u64 = (CHANNELS as u64) * (BITS as u64) / 8;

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
