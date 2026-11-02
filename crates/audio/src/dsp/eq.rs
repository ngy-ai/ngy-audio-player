//! 10 段参数均衡。
//!
//! 每段一个峰值滤波器，中心频率固定（见 [`EQ_FREQUENCIES`]），增益可调。
//! 增益为 0 的段换成直通，省掉乘加——大部分曲子大部分频段都是 0 dB。

use super::biquad::Biquad;
use super::params::{EQ_BANDS, EQ_FREQUENCIES};

pub(crate) struct Eq {
    /// `[频段][声道]`：左右声道必须各有一份状态。
    bands: [[Biquad; 2]; EQ_BANDS],
}

impl Eq {
    pub(crate) fn new() -> Self {
        Self {
            bands: [[Biquad::identity(); 2]; EQ_BANDS],
        }
    }

    pub(crate) fn update(&mut self, rate: f32, gains: &[f32; EQ_BANDS]) {
        for (index, gain) in gains.iter().enumerate() {
            // 采样率低到 16 kHz 段超出奈奎斯特时把它拉回来，别让系数算出 NaN。
            let freq = EQ_FREQUENCIES[index].min(rate * 0.45);
            let filter = if gain.abs() < 0.01 {
                Biquad::identity()
            } else {
                Biquad::peaking(rate, freq, *gain, 1.0)
            };
            self.bands[index][0].retune(&filter);
            self.bands[index][1].retune(&filter);
        }
    }

    pub(crate) fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let mut left = left;
        let mut right = right;
        for band in &mut self.bands {
            left = band[0].process(left);
            right = band[1].process(right);
        }
        (left, right)
    }

    pub(crate) fn reset(&mut self) {
        for band in &mut self.bands {
            band[0].reset();
            band[1].reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// 用 1 kHz 正弦跑一遍均衡，返回输出 / 输入的 RMS 比（dB）。
    fn boost_at_1k(gain_db: f32) -> f32 {
        let mut eq = Eq::new();
        let mut gains = [0.0; EQ_BANDS];
        gains[5] = gain_db; // 1 kHz
        eq.update(48_000.0, &gains);

        let mut input = Vec::new();
        let mut output = Vec::new();
        for index in 0..48_000 {
            let phase = (index as f64 / 48.0).fract() * std::f64::consts::TAU;
            let sample = phase.sin() as f32;
            let (y, _) = eq.process(sample, sample);
            if index > 4_800 {
                input.push(sample);
                output.push(y);
            }
        }
        20.0 * (rms(&output) / rms(&input)).log10()
    }

    #[test]
    fn band_gain_is_applied() {
        let gain = boost_at_1k(6.0);
        assert!((gain - 6.0).abs() < 0.3, "1 kHz 段 +6 dB 实测 {gain}");
    }

    #[test]
    fn flat_eq_is_transparent() {
        assert!(boost_at_1k(0.0).abs() < 0.05, "0 dB 应该完全直通");
    }
}
