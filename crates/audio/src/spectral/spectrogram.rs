//! 整条曲目的频谱图：帧 × bin 的 dBFS，量化成 u8。
//!
//! 只存 8 位：一张 5 分钟的立体声频谱图按 f32 存要 100 MB 以上，而界面一共
//! 就一千多个像素列，多出来的精度看不见。重建要用的精度不在这里 —— 它现场
//! 解码、现场做 FFT，只借这张图确定「涂的是哪一块」。

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use anyhow::bail;
use rustfft::num_complex::Complex32;

use super::grid::{Grid, SpectralConfig};
use super::stft::{Stft, copy_frame};
use crate::decode;
use crate::meta::TimeWindow;

/// 显示的动态范围。0 dBFS 是满幅正弦，-110 dB 以下一律当静音。
const FLOOR_DB: f32 = -110.0;
const CEIL_DB: f32 = 0.0;

/// 一张频谱图最多多少帧。
///
/// 帧 × bin 各占一个字节，蒙版也同形，所以帧数直接就是几百 MB 的内存。
/// 60k 帧在 2048/512 下约 10 分钟，超过这个量级说明该先把曲子切短。
const MAX_FRAMES: f64 = 60_000.0;

/// 一条曲目的频谱图。
#[derive(Clone, Debug)]
pub struct Spectrogram {
    pub grid: Grid,
    /// 实际解码出来的时长。
    pub duration: f64,
    level: Vec<u8>,
}

impl Spectrogram {
    /// 从现成的量化电平构造。正常路径走 [`analyze`]，这个入口给测试与离线工具用。
    pub fn from_levels(grid: Grid, duration: f64, level: Vec<u8>) -> Self {
        Self {
            grid,
            duration,
            level,
        }
    }

    pub fn frames(&self) -> usize {
        self.grid.frames
    }

    pub fn bins(&self) -> usize {
        self.grid.bins()
    }

    pub fn level(&self, frame: usize, bin: usize) -> u8 {
        let frame = frame.min(self.grid.frames.saturating_sub(1));
        let bin = bin.min(self.bins().saturating_sub(1));
        self.level
            .get(frame * self.bins() + bin)
            .copied()
            .unwrap_or(0)
    }

    /// 单元格的 dBFS。界面上读数用。
    pub fn db(&self, frame: usize, bin: usize) -> f32 {
        let level = self.level(frame, bin) as f32 / 255.0;
        FLOOR_DB + level * (CEIL_DB - FLOOR_DB)
    }

    /// 把一段重建结果写回图里，让界面显示修完以后的样子。
    ///
    /// 只更新**完整落在**这段 PCM 内部的帧：边界帧少了半截窗，算出来的能量
    /// 偏低，会把修好的地方画成一道暗缝。
    pub fn update_region(&mut self, start_frame: usize, start_sample: u64, samples: &[f32]) {
        if samples.len() < 2 || self.grid.frames == 0 {
            return;
        }
        let stft = Stft::new(self.grid.fft);
        let bins = self.bins();
        let half = (self.grid.fft / 2) as u64;
        let length = (samples.len() / 2) as u64;

        let first = start_frame.max(1);
        let last = self
            .grid
            .frames
            .min(start_frame + (length / self.grid.hop as u64) as usize);
        let mut padded = vec![0f32; self.grid.fft];
        let mut spectrum = vec![Complex32::new(0.0, 0.0); self.grid.fft];
        let mono: Vec<f32> = samples
            .chunks_exact(2)
            .map(|f| (f[0] + f[1]) * 0.5)
            .collect();
        let mono_start = start_sample as i64;

        for frame in first..last {
            let center = frame as u64 * self.grid.hop as u64;
            if center + half > start_sample + length || center < start_sample + half {
                continue;
            }
            copy_frame(&mono, mono_start, center as i64, &mut padded);
            stft.analyze(&padded, &mut spectrum);
            let base = frame * bins;
            for (bin, sample) in spectrum.iter().take(bins).enumerate() {
                self.level[base + bin] = quantize(stft.amplitude(sample.re, sample.im));
            }
        }
    }
}

/// 把整条曲目扫成频谱图。
///
/// 解码是流式的：只留一帧窗长的样本，内存占用与曲目长度无关（频谱图本身除外）。
pub fn analyze(
    path: &Path,
    window: Option<TimeWindow>,
    duration: Option<Duration>,
    config: SpectralConfig,
    cancel: &AtomicBool,
    progress: &AtomicU32,
) -> anyhow::Result<Spectrogram> {
    let mut decoder = decode::open_range(path, 48_000, window)?;
    let rate = decoder.spec().rate.max(1);
    let stft = Stft::new(config.fft);
    let bins = config.fft / 2 + 1;
    let hop = config.hop.max(1);
    let half = (config.fft / 2) as i64;

    let expected_samples = duration
        .map(|duration| duration.as_secs_f64() * rate as f64)
        .filter(|samples| *samples > 0.0);

    if let Some(duration) = duration {
        let frames = duration.as_secs_f64() * rate as f64 / hop as f64;
        if frames > MAX_FRAMES {
            bail!(
                "这首 {:.0} 分钟，按当前精度要 {:.0} 万帧，内存放不下；把要修的一段切出来，或换更粗的分析精度",
                duration.as_secs_f64() / 60.0,
                frames / 10_000.0
            );
        }
    }

    let mut level: Vec<u8> = Vec::new();
    let mut buffer: Vec<f32> = Vec::new();
    let mut head: i64 = 0;
    let mut total: i64 = 0;
    let mut frame = 0usize;

    let mut padded = vec![0f32; config.fft];
    let mut spectrum = vec![Complex32::new(0.0, 0.0); config.fft];

    while let Some(chunk) = decoder.next_chunk()? {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        for pair in chunk.chunks_exact(2) {
            buffer.push((pair[0] + pair[1]) * 0.5);
        }
        total += (chunk.len() / 2) as i64;

        loop {
            let start = frame as i64 * hop as i64 - half;
            if start + config.fft as i64 > total {
                break;
            }
            if start > head {
                let drop = ((start - head) as usize).min(buffer.len());
                buffer.drain(..drop);
                head += drop as i64;
            }
            copy_frame(&buffer, head, start + half, &mut padded);
            stft.analyze(&padded, &mut spectrum);

            let base = level.len();
            level.resize(base + bins, 0);
            for (bin, cell) in level[base..base + bins].iter_mut().enumerate() {
                let sample = spectrum[bin];
                *cell = quantize(stft.amplitude(sample.re, sample.im));
            }
            frame += 1;
            // 时长不明时没有上一道预算：边分析边守，别把内存吃光。
            if frame as f64 > MAX_FRAMES {
                bail!("音频太长（超过 {MAX_FRAMES:.0} 帧），请先切出要修的一段");
            }
        }

        if let Some(expected) = expected_samples
            && expected > 0.0
        {
            let ratio = (total as f64 / expected).clamp(0.0, 1.0);
            progress.store((ratio * 100.0) as u32, Ordering::Relaxed);
        }
    }

    if frame == 0 {
        bail!("没有可分析的音频");
    }
    progress.store(100, Ordering::Relaxed);

    Ok(Spectrogram {
        grid: Grid::new(rate, config, frame),
        duration: total as f64 / rate as f64,
        level,
    })
}

/// 幅度 → 0..=255 的 dBFS 量化。
fn quantize(amplitude: f32) -> u8 {
    let db = 20.0 * amplitude.max(1e-6).log10();
    let ratio = ((db - FLOOR_DB) / (CEIL_DB - FLOOR_DB)).clamp(0.0, 1.0);
    (ratio * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Option<std::path::PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        path.is_file().then_some(path)
    }

    fn analyze_tone() -> Option<Spectrogram> {
        let path = sample("tone.wav")?;
        Some(
            analyze(
                &path,
                None,
                Some(Duration::from_millis(1200)),
                SpectralConfig::COARSE,
                &AtomicBool::new(false),
                &AtomicU32::new(0),
            )
            .unwrap(),
        )
    }

    #[test]
    fn tone_shows_energy_at_its_frequency() {
        let Some(spectrogram) = analyze_tone() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let bin = spectrogram.grid.bin_at(440.0) as usize;
        // 取中间一帧，避开首尾的半截窗。
        let frame = spectrogram.frames() / 2;
        let peak = spectrogram.level(frame, bin);
        let far = spectrogram.level(frame, (spectrogram.bins() / 2).max(bin + 40));
        assert!(peak > 100, "440 Hz 处没有能量：{peak}");
        assert!(far < peak, "高频不该比基频还亮：{far} vs {peak}");
    }

    #[test]
    fn quantisation_keeps_full_scale_at_the_top() {
        assert_eq!(quantize(1.0), 255);
        assert_eq!(quantize(0.0), 0);
        assert!(quantize(0.001) < 200);
    }

    #[test]
    fn cancelled_analysis_reports_it() {
        let Some(path) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let error = analyze(
            &path,
            None,
            None,
            SpectralConfig::STANDARD,
            &AtomicBool::new(true),
            &AtomicU32::new(0),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("取消"));
    }
}
