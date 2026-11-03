//! 修复一段涂过的频谱：解码 → STFT → 重建 → 重叠相加，交回一段新 PCM。
//!
//! 解码一律**从头开始**，不用 seek。Symphonia 的精确 seek 只保证落在目标附近
//! （MP3 是帧边界，几十毫秒；ffmpeg 后端是重新开流），而这里要把重建结果按
//! 帧号贴回原曲，错一个样本就是一声「咔」。多解一遍前奏换来的是确定性。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, bail};
use rustfft::num_complex::Complex32;

use super::edit::{EditSet, SpectralEdit};
use super::grid::Grid;
use super::inpaint;
use super::mask::Mask;
use super::stft::{Stft, copy_frame, overlap_add};
use crate::decode;
use crate::meta::TimeWindow;

/// 一次最多重建多久。整段 STFT 要放进内存（帧 × bin × 2 × f32），
/// 一分钟 2048/512 的谱大约 24 MB，再多就该分段做了。
const MAX_SECONDS: f64 = 60.0;

/// 蒙版要处理成什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairMode {
    /// 插值重建：按四周的谱把这块「猜」回来。
    Reconstruct,
    /// 按固定量衰减，相位不动。
    Attenuate,
    /// 直接抹掉。
    Mute,
}

impl RepairMode {
    pub const ALL: [Self; 3] = [Self::Reconstruct, Self::Attenuate, Self::Mute];

    pub fn label(self) -> &'static str {
        match self {
            Self::Reconstruct => "插值重建",
            Self::Attenuate => "衰减",
            Self::Mute => "静音",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Reconstruct => "用四周的时间和频率补回来，适合短促的杂音",
            Self::Attenuate => "只把这块压下去，保留原来的相位",
            Self::Mute => "直接抹成静音，边界按羽化过渡",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RepairOptions {
    pub mode: RepairMode,
    /// 衰减 / 静音模式下的目标电平（dB）。
    pub attenuation_db: f32,
}

impl Default for RepairOptions {
    fn default() -> Self {
        Self {
            mode: RepairMode::Reconstruct,
            attenuation_db: -60.0,
        }
    }
}

/// 重建蒙版覆盖的区域，返回可以贴回原曲的一段 PCM。
pub fn render(
    path: &Path,
    window: Option<TimeWindow>,
    grid: &Grid,
    mask: &Mask,
    edits: &EditSet,
    options: &RepairOptions,
    cancel: &AtomicBool,
) -> anyhow::Result<SpectralEdit> {
    let Some(bounds) = mask.bounds() else {
        bail!("还没有涂抹任何区域");
    };
    if bounds.frames() == 0 || bounds.bins() == 0 {
        bail!("涂抹的区域是空的");
    }

    // 蒙版两侧各留几帧：相位增量要靠边界外的干净帧测，重叠相加也要留余量。
    let context = grid.fft / (2 * grid.hop.max(1)) + 2;
    let first = bounds.frame_start.saturating_sub(context);
    let last = (bounds.frame_end + context).min(grid.frames);
    if last <= first {
        bail!("涂抹的区域不在分析范围内");
    }
    let frames = last - first;
    if frames as f64 * grid.hop_seconds() > MAX_SECONDS {
        bail!(
            "一次最多修复 {MAX_SECONDS:.0} 秒；这块有 {:.1} 秒，拆成几段更稳",
            frames as f64 * grid.hop_seconds()
        );
    }

    let half = (grid.fft / 2) as i64;
    let start_sample = (first as i64 * grid.hop as i64 - half).max(0);
    let end_sample = last as i64 * grid.hop as i64 + half;
    let span = (end_sample - start_sample) as usize;
    let pcm = decode_span(path, window, grid.rate, start_sample, span, edits, cancel)?;

    let bins = grid.bins();
    let stft = Stft::new(grid.fft);

    let mut coverage = vec![0f32; frames * bins];
    for frame in 0..frames {
        for bin in 0..bins {
            coverage[frame * bins + bin] = mask.coverage(first + frame, bin);
        }
    }

    let mut channels: [Vec<f32>; 2] = [Vec::new(), Vec::new()];
    for (channel, output) in channels.iter_mut().enumerate() {
        *output = render_channel(
            &pcm,
            channel,
            start_sample,
            span,
            first,
            frames,
            grid,
            &stft,
            &coverage,
            options,
        );
    }

    // 取蒙版前后各一帧：外侧的重建结果与原音完全一致，这一段只是让贴回去的
    // 接缝落在「本来就一样」的地方。
    let out_start =
        ((bounds.frame_start.saturating_sub(1)) as i64 * grid.hop as i64).max(start_sample);
    let out_end = ((bounds.frame_end + 1) as i64 * grid.hop as i64)
        .min(end_sample)
        .max(out_start + 2);
    let offset = (out_start - start_sample) as usize;
    let length = (out_end - out_start) as usize;

    let mut samples = vec![0f32; length * 2];
    let crossfade = ((grid.rate as f32 * 0.002) as usize).min(length / 4).max(1);
    for index in 0..length {
        let fade = if index < crossfade {
            index as f32 / crossfade as f32
        } else if index + crossfade >= length {
            (length - 1 - index) as f32 / crossfade as f32
        } else {
            1.0
        }
        .clamp(0.0, 1.0);
        for channel in 0..2 {
            let original = pcm
                .get((offset + index) * 2 + channel)
                .copied()
                .unwrap_or(0.0);
            let rebuilt = channels[channel][offset + index];
            samples[index * 2 + channel] = original * (1.0 - fade) + rebuilt * fade;
        }
    }

    Ok(SpectralEdit::new(out_start as u64, samples))
}

/// 单声道：分析 → 重建 → 重叠相加 → 归一化。
#[allow(clippy::too_many_arguments)]
fn render_channel(
    pcm: &[f32],
    channel: usize,
    start_sample: i64,
    span: usize,
    first: usize,
    frames: usize,
    grid: &Grid,
    stft: &Stft,
    coverage: &[f32],
    options: &RepairOptions,
) -> Vec<f32> {
    let bins = grid.bins();
    let mono: Vec<f32> = pcm.chunks_exact(2).map(|pair| pair[channel]).collect();

    let mut re = vec![0f32; frames * bins];
    let mut im = vec![0f32; frames * bins];
    let mut spectrum = vec![Complex32::new(0.0, 0.0); grid.fft];
    let mut padded = vec![0f32; grid.fft];

    for frame in 0..frames {
        let center = (first + frame) as i64 * grid.hop as i64;
        copy_frame(&mono, start_sample, center, &mut padded);
        stft.analyze(&padded, &mut spectrum);
        for bin in 0..bins {
            re[frame * bins + bin] = spectrum[bin].re;
            im[frame * bins + bin] = spectrum[bin].im;
        }
    }

    match options.mode {
        RepairMode::Reconstruct => inpaint::reconstruct(&mut re, &mut im, frames, bins, coverage),
        RepairMode::Attenuate => {
            inpaint::attenuate(&mut re, &mut im, coverage, options.attenuation_db)
        }
        RepairMode::Mute => inpaint::attenuate(&mut re, &mut im, coverage, -120.0),
    }

    let mut out = vec![0f32; span];
    let mut weight = vec![0f32; span];
    let mut frame_out = vec![0f32; grid.fft];
    let half = grid.bins() - 1;
    for frame in 0..frames {
        let base = frame * bins;
        for bin in 0..bins {
            spectrum[bin] = Complex32::new(re[base + bin], im[base + bin]);
        }
        // 实信号的谱是共轭对称的：只存了 0..=N/2，逆变换前把另一半补回去。
        for bin in 1..half {
            spectrum[grid.fft - bin] = spectrum[bin].conj();
        }
        stft.synthesize(&mut spectrum, &mut frame_out);
        let center = (first + frame) as i64 * grid.hop as i64;
        overlap_add(
            &mut out,
            &mut weight,
            start_sample,
            &frame_out,
            center,
            stft.window(),
        );
    }

    for (value, weight) in out.iter_mut().zip(weight.iter()) {
        *value = if *weight > 1e-8 {
            *value / *weight
        } else {
            0.0
        };
    }
    out
}

/// 取回一段**原始** PCM（不叠加任何编辑），帧号从曲目时间窗起点算。
///
/// A/B 试听要拿它当「修复前」，撤销一处修复要用它把频谱图恢复成真实样子。
pub fn decode_frames(
    path: &Path,
    window: Option<TimeWindow>,
    rate: u32,
    start: u64,
    end: u64,
) -> anyhow::Result<Vec<f32>> {
    let frames = end.saturating_sub(start) as usize;
    if frames == 0 {
        return Ok(Vec::new());
    }
    decode_span(
        path,
        window,
        rate,
        start as i64,
        frames,
        &EditSet::default(),
        &AtomicBool::new(false),
    )
}

/// 解出 `[start, start + frames)` 这一段立体声，外面用零补齐。
///
/// 从曲目开头顺序解码再丢掉前面的部分：慢一点，但位置是精确的。
fn decode_span(
    path: &Path,
    window: Option<TimeWindow>,
    rate: u32,
    start: i64,
    frames: usize,
    edits: &EditSet,
    cancel: &AtomicBool,
) -> anyhow::Result<Vec<f32>> {
    let mut decoder = decode::open_range(path, 48_000, window)
        .with_context(|| format!("打开音频失败：{}", path.display()))?;
    let stream_rate = decoder.spec().rate.max(1);
    if stream_rate != rate {
        bail!("采样率与频谱图不一致（{stream_rate} ≠ {rate}），请重新分析");
    }

    let start = start.max(0) as u64;
    let mut out = Vec::with_capacity(frames * 2);
    let mut position = 0u64;

    while out.len() < frames * 2 {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        let Some(mut chunk) = decoder.next_chunk()? else {
            break;
        };
        if !edits.is_empty() {
            edits.apply(position as i64, &mut chunk);
        }
        let chunk_frames = (chunk.len() / 2) as u64;
        if position + chunk_frames > start {
            let from = start.saturating_sub(position) as usize;
            let take = (chunk_frames as usize - from).min(frames - out.len() / 2);
            out.extend_from_slice(&chunk[from * 2..(from + take) * 2]);
        }
        position += chunk_frames;
    }

    out.resize(frames * 2, 0.0);
    Ok(out)
}
