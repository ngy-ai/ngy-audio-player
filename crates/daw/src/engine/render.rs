//! 离线渲染：把整份工程（或其中一段）混成一个音频文件。
//!
//! 踩的是实时播放同一套 [`Mixer`]，区别只在时钟——这里自己按块推进，
//! 不必等设备回调，所以能比实时快得多。
//!
//! 边算边写，不先攒成 `Vec<f32>`：40 分钟的 48 kHz 立体声工程攒下来就是
//! 900 MB，长工程会平白吃掉半个内存。WAV 走 [`WavSink`]（先占位再回填长度），
//! 压缩格式走 [`Encoder`]，把 PCM 直接从管道灌给 ffmpeg，不落中间文件。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::bail;

use ngy_audio_engine::encode::Encoder;
use ngy_audio_engine::export::{BitDepth, DEFAULT_BITRATE, ExportFormat, WavSink};
use ngy_audio_engine::loudness::Meter;

use super::BLOCK_FRAMES;
use super::mixer::Mixer;
use super::params::ParamSnapshot;
use super::stems::StemOptions;
use crate::project::Project;
use crate::time::Frames;

/// 导出时的归一化方式。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Normalize {
    #[default]
    Off,
    /// 把峰值抬到 `target_db` dBFS。适合素材本身动态不大、只要不削顶的场合。
    Peak { target_db: f32 },
    /// 把积分响度抬到 `target_lufs` LUFS（EBU R128）。跨曲目音量一致靠它。
    Loudness { target_lufs: f32 },
}

/// 导出时的抖动策略。
///
/// 量化到整数采样时，低电平信号的误差会跟信号相关，听感上就是「量化台阶」；
/// 加一点三角分布噪声（TPDF）能把这种相关性打散成白噪。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dither {
    /// 16 bit 加、24 bit 不加：24 bit 的量化底噪本来就低到听不见。
    #[default]
    Auto,
    Off,
    Always,
}

impl Dither {
    pub fn enabled_for(self, depth: BitDepth) -> bool {
        match self {
            Self::Auto => depth == BitDepth::Bits16,
            Self::Off => false,
            Self::Always => true,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Always,
            Self::Always => Self::Off,
            Self::Off => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动（16 bit 开）",
            Self::Off => "关闭",
            Self::Always => "始终开",
        }
    }
}

/// 导出选项。
#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    pub format: ExportFormat,
    /// 要不要归一化、按哪种量归一化。开了要多混一遍测量，渲染时间翻倍。
    pub normalize: Normalize,
    /// WAV 的位深。压缩格式由编码器决定，这一项不起作用。
    pub depth: BitDepth,
    /// 量化抖动的时机。压缩格式由编码器自己处理，这一项只影响 WAV。
    pub dither: Dither,
    /// 编码码率（kbps）。只对 AAC / Opus 生效，其余格式按各自的参数编码。
    pub bitrate_kbps: u16,
    /// 分轨导出。`Some` 时由 [`render_stems`](super::render_stems) 按每一轨各写一个文件，
    /// [`render`] 自己忽略这一项。
    pub stems: Option<StemOptions>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Wav,
            normalize: Normalize::Off,
            depth: BitDepth::Bits16,
            dither: Dither::Auto,
            bitrate_kbps: DEFAULT_BITRATE,
            stems: None,
        }
    }
}

/// 把整份工程（或 `range` 指定的那一段）按 `options` 渲染出来。
///
/// WAV 直接写盘；其余格式的 PCM 流式灌给 ffmpeg，不留中间文件，所以也不受
/// WAV 的 4 GB 限制。`progress` 到 1.0 表示全部混完并写完，压缩格式之后只剩
/// ffmpeg 收尾。
pub fn render(
    project: &Project,
    range: Option<(Frames, Frames)>,
    output: impl Into<PathBuf>,
    options: RenderOptions,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    let output = output.into();
    let (start, total) = resolve_range(project, range);
    if total == 0 {
        bail!("没有可导出的内容：工程是空的，或者选区长度为零");
    }
    // 编码器缺失要早点说，别白渲染一遍再失败。
    if options.format != ExportFormat::Wav {
        ensure_encoder(options.format)?;
    }

    // 归一化要先把测量值扫出来：第一遍只混不写，第二遍按增益重混，
    // 进度因此对半分，用户看到的还是同一条进度条。
    let normalized = options.normalize != Normalize::Off;
    let gain = if normalized {
        measure_gain(
            project,
            start,
            total,
            options.normalize,
            cancel,
            |value: f32| progress(value * 0.5),
        )?
    } else {
        1.0
    };
    let progress = move |value: f32| {
        if normalized {
            progress(0.5 + value * 0.5)
        } else {
            progress(value)
        }
    };

    render_with_gain(
        project,
        Take { start, total, gain },
        output,
        options,
        cancel,
        progress,
    )
}

/// 增益已经定下来之后的那一段：挑编码器、写盘、失败或被取消时删掉半截文件。
///
/// 单独拆出来是给分轨导出复用：它先在整条混音上量一次归一化增益，
/// 再拿同一个增益写每一轨，否则每条分轨会被各自拉到同一响度，相对音量就没了。
pub(super) fn render_with_gain(
    project: &Project,
    take: Take,
    output: PathBuf,
    options: RenderOptions,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    if options.format == ExportFormat::Wav {
        return write_wav(
            project,
            take,
            options.depth,
            options.dither,
            output,
            cancel,
            progress,
        );
    }

    let mut encoder = Encoder::create(
        options.format,
        project.sample_rate,
        options.bitrate_kbps,
        output,
    )?;
    let result = render_into(
        &mut |block| encoder.write(block),
        project,
        take.start,
        take.total,
        take.gain,
        cancel,
        progress,
    );
    match result {
        Ok(()) => encoder.finish(),
        Err(error) => {
            encoder.abort();
            Err(error)
        }
    }
}

/// 把工程（或 `range` 那一段）渲染成 16 bit 立体声 WAV，不做归一化。
/// `progress` 收到 0..1 的比例。
///
/// `range` 以工程帧给出，超出工程长度的部分会被截掉；`None` 表示整条时间线。
/// 渲染失败或被取消时删掉半截文件：中途停下的结果对用户没有价值，
/// 留着只会让人以为导出成功了。
pub fn render_wav(
    project: &Project,
    range: Option<(Frames, Frames)>,
    output: impl Into<PathBuf>,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    let (start, total) = resolve_range(project, range);
    if total == 0 {
        bail!("没有可导出的内容：工程是空的，或者选区长度为零");
    }
    let take = Take {
        start,
        total,
        gain: 1.0,
    };
    write_wav(
        project,
        take,
        BitDepth::Bits16,
        Dither::Auto,
        output.into(),
        cancel,
        progress,
    )
}

/// 把 `range` 夹到工程范围内，返回 `(起点, 长度)`。
pub(super) fn resolve_range(
    project: &Project,
    range: Option<(Frames, Frames)>,
) -> (Frames, Frames) {
    match range {
        Some((start, end)) => {
            let end = end.min(project.length());
            (start.min(end), end.saturating_sub(start))
        }
        None => (0, project.length()),
    }
}

pub(super) fn ensure_encoder(format: ExportFormat) -> anyhow::Result<()> {
    if format.available() {
        return Ok(());
    }
    let encoder = format.encoder().unwrap_or("编码器");
    bail!(
        "导出 {} 需要 ffmpeg 带 {encoder} 编码器；没装 ffmpeg 时只能用 WAV",
        format.label()
    );
}

/// 空跑一遍混音，按 `mode` 量出该乘的增益。整段是静音时原样输出，
/// 别去乘一个无穷大。
pub(super) fn measure_gain(
    project: &Project,
    start: Frames,
    total: Frames,
    mode: Normalize,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<f32> {
    match mode {
        Normalize::Off => Ok(1.0),
        Normalize::Peak { target_db } => {
            let mut peak = 0.0f32;
            render_into(
                &mut |block| {
                    for sample in block {
                        peak = peak.max(sample.abs());
                    }
                    Ok(())
                },
                project,
                start,
                total,
                1.0,
                cancel,
                progress,
            )?;
            Ok(gain_from_levels(peak_db(peak), target_db))
        }
        Normalize::Loudness { target_lufs } => {
            let mut meter = Meter::new(project.sample_rate);
            render_into(
                &mut |block| {
                    // 混音器给的都是整帧的立体声交错样本，两两成对喂给响度表。
                    for frame in block.chunks_exact(2) {
                        meter.push(frame[0], frame[1]);
                    }
                    Ok(())
                },
                project,
                start,
                total,
                1.0,
                cancel,
                progress,
            )?;
            Ok(gain_from_levels(meter.reading().integrated, target_lufs))
        }
    }
}

fn peak_db(peak: f32) -> f32 {
    if peak <= 0.0 {
        // 静音：让它落进下面同一个分支，别去取 0 的对数。
        f32::NEG_INFINITY
    } else {
        20.0 * peak.log10()
    }
}

/// 目标值减实测值，换成增益倍数。实测无效（静音）就原样输出。
fn gain_from_levels(measured: f32, target: f32) -> f32 {
    if !measured.is_finite() {
        return 1.0;
    }
    10f32
        .powf((target.clamp(-60.0, 0.0) - measured) / 20.0)
        .clamp(0.0, 64.0)
}

/// 一次渲染要混的那一段：从哪一帧起、混多长、整段乘多少增益。
///
/// 三个值总是一起出现，凑成结构既少传参数，也不会出现「把长度当增益传」这种糊。
#[derive(Clone, Copy)]
pub(super) struct Take {
    pub(super) start: Frames,
    pub(super) total: Frames,
    pub(super) gain: f32,
}

fn write_wav(
    project: &Project,
    take: Take,
    depth: BitDepth,
    dither: Dither,
    output: PathBuf,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    // RIFF 的长度字段只有 32 位。等到写满 4 GB 再报错，用户已经白等半天了。
    // 压缩格式不进这里：它们走管道，没有中间文件。
    if take.total.saturating_mul(depth.frame_bytes()) > u32::MAX as u64 {
        let minutes = take.total as f64 / project.sample_rate.max(1) as f64 / 60.0;
        bail!(
            "要导出的内容有 {minutes:.1} 分钟，{} 立体声 WAV 装不下（上限 4 GB）；\
             缩小选区、把位深换成 16 bit，或者改用 FLAC 之类的压缩格式",
            depth.label()
        );
    }

    let mut sink =
        WavSink::create(output, project.sample_rate, depth)?.with_dither(dither.enabled_for(depth));
    let written = render_into(
        &mut |block| sink.write(block),
        project,
        take.start,
        take.total,
        take.gain,
        cancel,
        progress,
    );
    match written {
        Ok(()) => sink.finish(),
        Err(error) => {
            sink.abort();
            Err(error)
        }
    }
}

pub(super) fn render_into(
    write: &mut impl FnMut(&[f32]) -> anyhow::Result<()>,
    project: &Project,
    start: Frames,
    total: Frames,
    gain: f32,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    // 从选区开头起步：混音器会把每条轨的解码游标直接对到那里。
    // 离线渲染不带参数快照：导出的应该是工程里存的值，不是界面正在拖的临时值。
    let mut mixer = Mixer::new(project, start, Arc::new(ParamSnapshot::new()));
    // 复用一个缓冲，别每块都重新分配。
    let mut block = Vec::new();
    let mut written: Frames = 0;

    while written < total {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        // 最后一块按剩余长度收尾，工程末尾之外不必再补静音。
        let frames = (total - written).min(BLOCK_FRAMES as u64) as usize;
        mixer.mix(&mut block, frames)?;
        if gain != 1.0 {
            for sample in &mut block {
                *sample *= gain;
            }
        }
        write(&block)?;
        written += frames as u64;
        progress((written as f32 / total as f32).clamp(0.0, 1.0));
    }

    progress(1.0);
    Ok(())
}

/// 把工程（或 `range`）渲染成内存里的交错 `f32`，不写盘、不量化。
///
/// 和 `render` / `render_wav` 共用 `render_into`，也就是同一个 `Mixer`：
/// 想验「实时播放与离线导出逐样本一致」时，拿它和混音器的输出直接比即可。
pub fn render_samples(
    project: &Project,
    range: Option<(Frames, Frames)>,
    cancel: &AtomicBool,
) -> anyhow::Result<Vec<f32>> {
    let (start, total) = resolve_range(project, range);
    let mut out: Vec<f32> = Vec::with_capacity((total as usize).saturating_mul(2));
    render_into(
        &mut |block: &[f32]| {
            out.extend_from_slice(block);
            Ok(())
        },
        project,
        start,
        total,
        1.0,
        cancel,
        |_| {},
    )?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Clip;
    use ngy_audio_engine::decode;
    use std::path::{Path, PathBuf};

    const RATE: u32 = 48_000;

    #[test]
    fn dither_rotation_covers_three_states() {
        assert_eq!(Dither::Auto.next(), Dither::Always);
        assert_eq!(Dither::Always.next(), Dither::Off);
        assert_eq!(Dither::Off.next(), Dither::Auto);
    }

    #[test]
    fn auto_dither_only_touches_16_bit() {
        assert!(Dither::Auto.enabled_for(BitDepth::Bits16));
        assert!(!Dither::Auto.enabled_for(BitDepth::Bits24));
        assert!(Dither::Always.enabled_for(BitDepth::Bits24));
        assert!(!Dither::Off.enabled_for(BitDepth::Bits16));
    }

    fn sample(name: &str) -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        path.is_file().then_some(path)
    }

    fn temp_output(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ngy-daw-render-{}-{tag}.wav", std::process::id()))
    }

    fn one_second_project() -> Option<Project> {
        let source = sample("tone.wav")?;
        let mut project = Project::new("渲染", RATE);
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new(source, 0, RATE as u64));
        Some(project)
    }

    fn decode_all(path: &Path) -> Vec<f32> {
        let mut decoder = decode::open(path, RATE).unwrap();
        let mut out = Vec::new();
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            out.extend_from_slice(&chunk);
        }
        out
    }

    #[test]
    fn renders_project_length_worth_of_audio() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("basic");
        render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).unwrap();

        let samples = decode_all(&output);
        // 工程长度多少就写多少：末尾不补静音，也不多截一段。
        assert_eq!(samples.len() / 2, RATE as usize, "导出长度应等于工程长度");
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(peak > 0.01, "导出的文件是静音的，峰值 {peak}");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn progress_runs_to_one() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("progress");
        let seen = std::cell::Cell::new(0.0f32);
        render_wav(&project, None, &output, &AtomicBool::new(false), |value| {
            assert!(value >= seen.get(), "进度不该倒退：{value}");
            seen.set(value);
        })
        .unwrap();
        assert!((seen.get() - 1.0).abs() < f32::EPSILON, "最后应当是 1.0");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn cancel_leaves_no_partial_file() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("cancel");
        let cancel = AtomicBool::new(true);
        assert!(render_wav(&project, None, &output, &cancel, |_| {}).is_err());
        assert!(!output.exists(), "取消后不该留下半截文件");
    }

    #[test]
    fn range_limits_what_gets_written() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("range");
        // 0.25–0.75 秒：导出 0.5 秒，起点之后的内容才对。
        let range = (RATE as u64 / 4, RATE as u64 * 3 / 4);
        render_wav(
            &project,
            Some(range),
            &output,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();

        let samples = decode_all(&output);
        assert_eq!(samples.len() / 2, RATE as usize / 2, "只该导出选区长度");
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(peak > 0.01, "选区里应当有声音");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn range_past_the_end_is_clamped() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("clamp");
        let range = (0, RATE as u64 * 10);
        render_wav(
            &project,
            Some(range),
            &output,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();

        let samples = decode_all(&output);
        assert_eq!(samples.len() / 2, RATE as usize, "超出工程长度的部分要截掉");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn over_four_gigabytes_is_rejected_before_rendering() {
        let mut project = Project::new("超长", RATE);
        let track = project.add_track("A");
        // 7 小时 @ 48 kHz 立体声 16 bit 约 4.8 GB，超过 RIFF 能表示的 4 GB。
        let frames = RATE as u64 * 3600 * 7;
        project.add_clip(track, Clip::new("missing.wav".into(), 0, frames));

        let output = temp_output("huge");
        let error =
            render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("4 GB"), "错误信息要说明上限：{text}");
        assert!(!output.exists(), "预检失败不该建文件");
    }

    #[test]
    fn normalize_lifts_the_peak_to_the_target() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("normalize");
        let options = RenderOptions {
            normalize: Normalize::Peak { target_db: -3.0 },
            ..Default::default()
        };
        render(
            &project,
            None,
            &output,
            options,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();

        let samples = decode_all(&output);
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        let peak_db = 20.0 * peak.max(1e-6).log10();
        assert!(
            (peak_db - -3.0).abs() < 0.2,
            "归一化后峰值应约 -3 dBFS，实际 {peak_db}"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn loudness_normalization_hits_the_target() {
        let Some(tone) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        // 3 秒片段（素材只有 1.2 秒，剩下的静音会被响度表的门限滤掉）。
        let mut project = Project::new("响度", RATE);
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 3));

        let output = temp_output("loudness");
        let options = RenderOptions {
            normalize: Normalize::Loudness { target_lufs: -20.0 },
            ..Default::default()
        };
        render(
            &project,
            None,
            &output,
            options,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();

        // 用同一套响度表去量导出结果：测量口径一致，剩下的差就是归一化的误差。
        let samples = decode_all(&output);
        let mut meter = Meter::new(RATE);
        for frame in samples.chunks_exact(2) {
            meter.push(frame[0], frame[1]);
        }
        let integrated = meter.reading().integrated;
        assert!(
            (integrated - -20.0).abs() < 0.5,
            "积分响度应约 -20 LUFS，实际 {integrated}"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn twenty_four_bit_wav_has_the_right_header() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("24bit");
        let options = RenderOptions {
            depth: BitDepth::Bits24,
            ..Default::default()
        };
        render(
            &project,
            None,
            &output,
            options,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();

        let bytes = std::fs::read(&output).unwrap();
        // 44 字节头 + 每帧 2 声道 × 3 字节。
        assert_eq!(bytes.len() as u64, 44 + RATE as u64 * 6);
        assert_eq!(
            u16::from_le_bytes([bytes[32], bytes[33]]),
            6,
            "头里的块对齐应当是 6 字节"
        );
        assert_eq!(
            u16::from_le_bytes([bytes[34], bytes[35]]),
            24,
            "头里的位深应当是 24"
        );

        let samples = decode_all(&output);
        assert_eq!(samples.len() / 2, RATE as usize, "24 bit 也要能解回整段");
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(peak > 0.01, "24 bit 导出的文件不该是静音");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn empty_project_is_an_error_and_writes_nothing() {
        let project = Project::new("空", RATE);
        let output = temp_output("empty");
        assert!(render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).is_err());
        assert!(!output.exists());
    }
}
