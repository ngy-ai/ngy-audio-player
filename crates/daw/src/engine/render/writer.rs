//! 分块混音与写盘：两者共用一条 `render_into` 回调链。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::bail;

use ngy_audio_engine::export::{BitDepth, WavSink};
use ngy_audio_engine::resample::StreamResampler;

use super::super::BLOCK_FRAMES;
use super::super::mixer::Mixer;
use super::super::params::ParamSnapshot;
use super::options::{Dither, Take};
use crate::project::Project;
use crate::time::Frames;

#[allow(clippy::too_many_arguments)]
pub(in crate::engine) fn write_wav(
    project: &Project,
    take: Take,
    depth: BitDepth,
    dither: Dither,
    output_rate: Option<u32>,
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

    let rate = output_rate.unwrap_or(project.sample_rate);
    let mut sink = WavSink::create(output, rate, depth)?.with_dither(dither.enabled_for(depth));
    let written = render_into(
        &mut |block| sink.write(block),
        project,
        take.start,
        take.total,
        take.gain,
        output_rate,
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

#[allow(clippy::too_many_arguments)]
pub(in crate::engine) fn render_into(
    write: &mut impl FnMut(&[f32]) -> anyhow::Result<()>,
    project: &Project,
    start: Frames,
    total: Frames,
    gain: f32,
    output_rate: Option<u32>,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    // 从选区开头起步：混音器会把每条轨的解码游标直接对到那里。
    // 离线渲染不带参数快照：导出的应该是工程里存的值，不是界面正在拖的临时值。
    let mut mixer = Mixer::new(project, start, Arc::new(ParamSnapshot::new()));
    // 目标采样率和工程不同时才起重采样器：CD 预设要 44.1 kHz，其余路径零开销。
    let mut resampler = output_rate
        .filter(|rate| *rate != project.sample_rate)
        .map(|rate| StreamResampler::new(project.sample_rate, rate, 2))
        .transpose()?;
    // 复用一个缓冲，别每块都重新分配。
    let mut block = Vec::new();
    let mut converted = Vec::new();
    let mut written: Frames = 0;

    // 延迟补偿会把整条混音往后推 `latency` 帧：先把这几帧空跑掉再开始写，
    // 写出去的样本才与时间线对齐。空跑掉的尾部正好是末尾那一截，
    // 所以「多跑几帧」和「不吞掉尾音」是同一件事。
    let mut skipped: Frames = 0;
    while skipped < mixer.latency() {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        let frames = (mixer.latency() - skipped).min(BLOCK_FRAMES as u64) as usize;
        mixer.mix(&mut block, frames)?;
        skipped += frames as u64;
    }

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
        if let Some(resampler) = resampler.as_mut() {
            converted.clear();
            resampler.process(&block, &mut converted);
            write(&converted)?;
        } else {
            write(&block)?;
        }
        written += frames as u64;
        progress((written as f32 / total as f32).clamp(0.0, 1.0));
    }

    // 重采样器的 FFT 有内部延迟，收尾时要把压着的样本推出来，否则尾音会短一截。
    if let Some(resampler) = resampler.as_mut() {
        let mut tail = Vec::new();
        resampler.finish(&mut tail);
        write(&tail)?;
    }

    progress(1.0);
    Ok(())
}
