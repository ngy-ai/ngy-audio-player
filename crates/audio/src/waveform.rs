//! 波形峰值缓存：把一条曲目扫成固定数量的桶，给界面画波形。
//!
//! 只存「每桶峰值 + RMS」，不存样本：一首 5 分钟的歌是几百 KB 的 `f32`，
//! 界面每一帧都能直接画，不用一边画一边解码。
//!
//! 扫描在后台线程跑（`decode` 会真的解一遍），调用方负责不要卡住界面。

use std::path::Path;
use std::time::Duration;

use crate::decode;
use crate::meta::TimeWindow;

/// 一个桶的统计。取值都在 0..1。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bucket {
    pub peak: f32,
    pub rms: f32,
}

/// 整条曲目的波形。
#[derive(Clone, Debug, Default)]
pub struct Waveform {
    pub buckets: Vec<Bucket>,
    /// 扫描覆盖的时长（秒）。选区的换算要用它。
    pub duration: f64,
}

impl Waveform {
    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    /// 0..1 的横向位置 → 桶下标。
    pub fn bucket_at(&self, ratio: f32) -> Option<usize> {
        if self.buckets.is_empty() {
            return None;
        }
        let last = self.buckets.len() - 1;
        let index = (ratio.clamp(0.0, 1.0) * last as f32).round() as usize;
        Some(index.min(last))
    }
}

/// 扫一条曲目。
///
/// `buckets` 是希望的分辨率，通常就是界面上的像素宽度。`duration` 缺省时
/// 先数一遍帧数再扫第二遍——只有拿不到时长的容器才会走这条贵路径。
pub fn scan(
    path: &Path,
    window: Option<TimeWindow>,
    duration: Option<Duration>,
    buckets: usize,
) -> anyhow::Result<Waveform> {
    let buckets = buckets.max(1);
    let duration = duration.filter(|duration| !duration.is_zero());

    // 第一遍只为知道总帧数（便宜的情况直接跳过）。
    let (total_frames, rate) = match duration {
        Some(duration) => {
            let decoder = decode::open_range(path, 48_000, window)?;
            let rate = decoder.spec().rate.max(1);
            let frames = (duration.as_secs_f64() * rate as f64).round() as u64;
            (frames.max(1), rate)
        }
        None => {
            let mut decoder = decode::open_range(path, 48_000, window)?;
            let rate = decoder.spec().rate.max(1);
            let mut frames = 0u64;
            while let Some(chunk) = decoder.next_chunk()? {
                frames += (chunk.len() / 2) as u64;
            }
            (frames.max(1), rate)
        }
    };

    let mut sums = vec![0f64; buckets];
    let mut counts = vec![0u64; buckets];
    let mut peaks = vec![0f32; buckets];

    let mut decoder = decode::open_range(path, 48_000, window)?;
    let mut frame_index = 0u64;
    while let Some(chunk) = decoder.next_chunk()? {
        for frame in chunk.chunks_exact(2) {
            let bucket = (frame_index * buckets as u64 / total_frames).min(buckets as u64 - 1);
            let bucket = bucket as usize;
            let mono = (frame[0] + frame[1]) * 0.5;
            sums[bucket] += (mono * mono) as f64;
            counts[bucket] += 1;
            peaks[bucket] = peaks[bucket].max(frame[0].abs()).max(frame[1].abs());
            frame_index += 1;
        }
    }

    let buckets = (0..buckets)
        .map(|index| Bucket {
            peak: peaks[index].min(1.0),
            rms: if counts[index] == 0 {
                0.0
            } else {
                ((sums[index] / counts[index] as f64).sqrt() as f32).min(1.0)
            },
        })
        .collect();

    Ok(Waveform {
        buckets,
        duration: frame_index as f64 / rate as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample(name: &str) -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        path.is_file().then_some(path)
    }

    #[test]
    fn tone_has_peaks_across_the_whole_waveform() {
        let Some(path) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let waveform = scan(&path, None, Some(Duration::from_millis(1200)), 64).unwrap();
        assert_eq!(waveform.buckets.len(), 64);
        assert!(
            waveform.duration > 1.0,
            "时长应接近 1.2 s：{}",
            waveform.duration
        );
        // 正弦样本整段都有能量：不该出现整桶为 0 的洞。
        // 测试样本本身只有约 -21 dBFS，阈值按它的量级来定。
        let quiet = waveform
            .buckets
            .iter()
            .filter(|bucket| bucket.peak < 0.02)
            .count();
        assert!(quiet < 4, "有 {quiet} 个桶几乎没有能量");
    }

    #[test]
    fn bucket_lookup_is_clamped() {
        let waveform = Waveform {
            buckets: vec![Bucket::default(); 10],
            duration: 1.0,
        };
        assert_eq!(waveform.bucket_at(0.0), Some(0));
        assert_eq!(waveform.bucket_at(1.0), Some(9));
        assert_eq!(waveform.bucket_at(-1.0), Some(0));
        assert_eq!(Waveform::default().bucket_at(0.5), None);
    }

    #[test]
    fn unknown_duration_still_scans() {
        let Some(path) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let waveform = scan(&path, None, None, 16).unwrap();
        assert_eq!(waveform.buckets.len(), 16);
        assert!(waveform.duration > 0.5);
    }
}
