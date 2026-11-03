//! 短时傅里叶变换与重叠相加。
//!
//! 分析窗和合成窗都是周期 Hann；4 倍重叠时 `sum(w²)` 是常数，所以只要谱没被
//! 改过，分析与合成串起来就是**完全重建**（误差在 f32 舍入级别）。频谱修复
//! 依赖这一点：没涂到的地方应当和原音一模一样，否则「修一处、脏一片」。

use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// 一次分析 / 合成共用的变换器。
pub(crate) struct Stft {
    size: usize,
    window: Vec<f32>,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    /// 加窗后满幅正弦的谱峰 ≈ 1.0 的换算系数。
    scale: f32,
}

impl Stft {
    pub(crate) fn new(size: usize) -> Self {
        let size = size.max(64);
        let mut planner = FftPlanner::<f32>::new();
        let window: Vec<f32> = (0..size)
            .map(|index| 0.5 - 0.5 * (std::f32::consts::TAU * index as f32 / size as f32).cos())
            .collect();
        let sum: f32 = window.iter().sum();
        Self {
            size,
            forward: planner.plan_fft_forward(size),
            inverse: planner.plan_fft_inverse(size),
            // 正弦幅度 A 在谱峰上是 A/2 * sum(w)，反过来就是 2/sum(w)。
            scale: if sum > 0.0 { 2.0 / sum } else { 0.0 },
            window,
        }
    }

    pub(crate) fn window(&self) -> &[f32] {
        &self.window
    }

    /// 谱幅度 → 满幅正弦为 1.0 的线性幅度。
    pub(crate) fn amplitude(&self, re: f32, im: f32) -> f32 {
        (re * re + im * im).sqrt() * self.scale
    }

    /// 加窗、变换。`samples` 必须是 `size` 个样本。
    pub(crate) fn analyze(&self, samples: &[f32], out: &mut [Complex32]) {
        debug_assert_eq!(samples.len(), self.size);
        debug_assert_eq!(out.len(), self.size);
        for (slot, (sample, window)) in out.iter_mut().zip(samples.iter().zip(&self.window)) {
            *slot = Complex32::new(sample * window, 0.0);
        }
        self.forward.process(out);
    }

    /// 逆变换、加合成窗。输出是「还没做重叠归一化」的一帧。
    pub(crate) fn synthesize(&self, spectrum: &mut [Complex32], out: &mut [f32]) {
        debug_assert_eq!(out.len(), self.size);
        self.inverse.process(spectrum);
        let inverse = 1.0 / self.size as f32;
        for (slot, (value, window)) in out.iter_mut().zip(spectrum.iter().zip(&self.window)) {
            *slot = value.re * inverse * window;
        }
    }
}

/// 从 `pcm`（`pcm[0]` 对应全局样本 `pcm_start`）里取以 `center` 为中心的一帧。
///
/// 越界（曲目开头 / 结尾之外）补零：这是 STFT 的标准边界处理，也让第 0 帧
/// 与最后一帧的半截窗口保持对称。
pub(crate) fn copy_frame(pcm: &[f32], pcm_start: i64, center: i64, out: &mut [f32]) {
    let start = center - out.len() as i64 / 2;
    for (index, slot) in out.iter_mut().enumerate() {
        let at = start + index as i64 - pcm_start;
        *slot = if at >= 0 && (at as usize) < pcm.len() {
            pcm[at as usize]
        } else {
            0.0
        };
    }
}

/// 把一帧按中心位置叠加到输出上，同时累计 `sum(w²)` 供归一化。
pub(crate) fn overlap_add(
    out: &mut [f32],
    weight: &mut [f32],
    out_start: i64,
    frame: &[f32],
    center: i64,
    window: &[f32],
) {
    let start = center - frame.len() as i64 / 2;
    for (index, value) in frame.iter().enumerate() {
        let at = start + index as i64 - out_start;
        if at >= 0 && (at as usize) < out.len() {
            let at = at as usize;
            out[at] += value;
            weight[at] += window[index] * window[index];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, hz: f32, rate: f32) -> Vec<f32> {
        (0..frames)
            .map(|index| (std::f32::consts::TAU * hz * index as f32 / rate).sin() * 0.5)
            .collect()
    }

    /// 不改谱的情况下，分析与合成应当完全还原原信号。
    #[test]
    fn round_trip_reconstructs_the_signal() {
        let size = 2048;
        let hop = 512;
        let rate = 48_000.0;
        let stft = Stft::new(size);
        let signal = tone(16_384, 440.0, rate);

        let frames = signal.len() / hop;
        let mut acc = vec![0f32; frames * hop];
        let mut weight = vec![0f32; frames * hop];
        let mut spectrum = vec![Complex32::new(0.0, 0.0); size];
        let mut padded = vec![0f32; size];
        let mut frame = vec![0f32; size];

        for index in 0..frames {
            let center = (index * hop) as i64;
            copy_frame(&signal, 0, center, &mut padded);
            stft.analyze(&padded, &mut spectrum);
            stft.synthesize(&mut spectrum, &mut frame);
            overlap_add(&mut acc, &mut weight, 0, &frame, center, stft.window());
        }

        let mut worst = 0.0f32;
        // 首尾各留几帧，那里窗口本来就不完整。
        for index in size..(frames - 4) * hop {
            let value = if weight[index] > 1e-9 {
                acc[index] / weight[index]
            } else {
                0.0
            };
            worst = worst.max((value - signal[index]).abs());
        }
        assert!(worst < 1e-5, "重建误差 {worst}");
    }

    #[test]
    fn amplitude_reads_a_windowed_sine_at_full_scale() {
        let size = 2048;
        let stft = Stft::new(size);
        let mut spectrum = vec![Complex32::new(0.0, 0.0); size];
        // 44.1 kHz 下第 46 号 bin 正好是 1000 Hz 附近，取一个整数周期对齐的位置。
        let bin = 64.0f32;
        let samples: Vec<f32> = (0..size)
            .map(|index| (std::f32::consts::TAU * bin * index as f32 / size as f32).sin())
            .collect();
        stft.analyze(&samples, &mut spectrum);
        let amplitude = stft.amplitude(spectrum[64].re, spectrum[64].im);
        assert!(
            (amplitude - 1.0).abs() < 0.01,
            "满幅正弦应读到 1.0，实际 {amplitude}"
        );
    }
}
