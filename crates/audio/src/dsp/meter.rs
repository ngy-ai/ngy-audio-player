//! 峰值表：混音线程写、界面线程读，两边只碰原子量。
//!
//! 表要跨线程又要便宜：写端每块写一次（块内取最大绝对值），读端读走并归零。
//! 写端只「取大」，读端「取走即清零」，因此界面读得比混音慢也不会漏掉中间的
//! 峰值；反过来说，界面两次读之间只有最大值，平均值对判断增益结构没用。
//!
//! 逐样本写原子量会让缓存行一直在两个核之间弹，所以这里坚持按块写。

use std::sync::atomic::{AtomicU32, Ordering};

/// 一段信号的电平表。读数是线性幅度，`1.0` 就是 0 dBFS。
#[derive(Debug, Default)]
pub struct PeakMeter {
    peak: AtomicU32,
    clips: AtomicU32,
}

impl PeakMeter {
    pub const fn new() -> Self {
        Self {
            peak: AtomicU32::new(0),
            clips: AtomicU32::new(0),
        }
    }

    /// 混音线程：一块写一次。
    ///
    /// 超过 0 dBFS 的块计一次削波。计的是「块」而不是「样本」：逐样本计数在
    /// 一个过载的块里会一次涨几百，读数失去意义。
    pub fn observe_block(&self, block: &[f32]) {
        let mut peak = 0.0f32;
        for sample in block {
            // 波形里的 NaN 会污染「取大」：`max` 与 NaN 比较永远为假，正好跳过。
            let magnitude = sample.abs();
            if magnitude > peak {
                peak = magnitude;
            }
        }
        if peak > 1.0 {
            self.clips.fetch_add(1, Ordering::Relaxed);
        }
        self.raise(peak);
    }

    /// 界面线程：读走峰值并归零。界面按自己的帧率调用，不必跟混音块对齐。
    pub fn take(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::AcqRel))
    }

    /// 界面线程：读走削波次数并清零。
    ///
    /// 混音线程永远不会重置这个计数，只有界面自己读走或用户手动清零。
    pub fn take_clips(&self) -> u32 {
        self.clips.swap(0, Ordering::AcqRel)
    }

    /// 这一块没有信号（轨道被静音 / 整条跳过）。
    ///
    /// 直接压到 0，否则表会停在最后一次读数上，看起来像还在响。
    pub fn clear(&self) {
        self.peak.store(0, Ordering::Release);
    }

    /// 与已有值取大。界面还没读走时不丢峰值，读走之后自然归零。
    fn raise(&self, peak: f32) {
        let mut current = self.peak.load(Ordering::Relaxed);
        while peak > f32::from_bits(current) {
            match self.peak.compare_exchange_weak(
                current,
                peak.to_bits(),
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_peak_is_kept_until_the_reader_takes_it() {
        let meter = PeakMeter::new();
        meter.observe_block(&[0.1, -0.5, 0.25]);
        meter.observe_block(&[0.2, -0.3]);
        assert!(
            (meter.take() - 0.5).abs() < 1e-6,
            "应当保留两次读数的最大值"
        );
        assert_eq!(meter.take(), 0.0, "读走之后要归零");
    }

    #[test]
    fn clipping_counts_blocks_above_full_scale() {
        let meter = PeakMeter::new();
        meter.observe_block(&[1.0, -1.0]);
        assert_eq!(meter.take_clips(), 0, "刚好 0 dBFS 不算削波");
        meter.observe_block(&[1.2, -0.1]);
        meter.observe_block(&[0.1, -3.0]);
        assert_eq!(meter.take_clips(), 2, "两个越界的块各计一次");
        assert_eq!(meter.take_clips(), 0, "读走即清零");
    }

    #[test]
    fn clearing_drops_the_last_reading() {
        let meter = PeakMeter::new();
        meter.observe_block(&[0.8]);
        meter.clear();
        assert_eq!(meter.take(), 0.0, "静音轨不该残留上一次的值");
    }

    #[test]
    fn nan_samples_are_ignored() {
        let meter = PeakMeter::new();
        meter.observe_block(&[f32::NAN, 0.25]);
        assert!((meter.take() - 0.25).abs() < 1e-6);
    }
}
