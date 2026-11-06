//! 对外的渲染入口：`render` / `render_wav` / `render_samples`。

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anyhow::bail;

use ngy_audio_engine::encode::Encoder;
use ngy_audio_engine::export::{BitDepth, ExportFormat};

use super::measure::measure_gain;
use super::options::{Dither, Normalize, RenderOptions, Take, ensure_encoder, resolve_range};
use super::writer::{render_into, write_wav};
use crate::project::Project;
use crate::time::Frames;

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
            options.true_peak_ceiling_db,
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
pub(in crate::engine) fn render_with_gain(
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
            options.output_rate,
            output,
            cancel,
            progress,
        );
    }

    let rate = options.output_rate.unwrap_or(project.sample_rate);
    let mut encoder = Encoder::create(options.format, rate, options.bitrate_kbps, output)?;
    let result = render_into(
        &mut |block| encoder.write(block),
        project,
        take.start,
        take.total,
        take.gain,
        options.output_rate,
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
        None,
        output.into(),
        cancel,
        progress,
    )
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
        None,
        cancel,
        |_| {},
    )?;
    Ok(out)
}
