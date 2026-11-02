//! 效果链：门 → 均衡 → 压缩 → 单声道下混。
//!
//! 顺序是有意的：先把底噪关掉，再塑形，最后控制动态；下混放最后，
//! 前面的判断都基于原始的两声道。

use super::dynamics::{Compressor, Gate};
use super::eq::Eq;
use super::params::{FxParams, FxSettings};

pub struct Chain {
    rate: f32,
    eq: Eq,
    gate: Gate,
    compressor: Compressor,
    settings: FxSettings,
    /// 已经同步过的参数版本。0 表示还没同步过。
    version: u64,
    primed: bool,
}

impl Chain {
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(8_000) as f32;
        Self {
            rate,
            eq: Eq::new(),
            gate: Gate::new(rate),
            compressor: Compressor::new(rate),
            settings: FxSettings::default(),
            version: 0,
            primed: false,
        }
    }

    /// 每块开头调一次。参数没变就直接返回，不重算系数。
    pub fn sync(&mut self, params: &FxParams) {
        let version = params.version();
        if self.primed && version == self.version {
            return;
        }
        self.primed = true;
        self.version = version;
        self.settings = params.settings();
        self.eq.update(self.rate, &self.settings.eq);
        self.gate.update(&self.settings.gate);
        self.compressor.update(&self.settings.compressor);
    }

    /// 关掉时完全直通；开了但所有参数都是默认值时也只是多跑几段滤波。
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.settings.enabled {
            return (left, right);
        }

        let (left, right) = if self.settings.gate.enabled {
            self.gate.process(left, right)
        } else {
            (left, right)
        };
        let (left, right) = self.eq.process(left, right);
        let (left, right) = if self.settings.compressor.enabled {
            self.compressor.process(left, right)
        } else {
            (left, right)
        };

        if self.settings.mono {
            let mono = (left + right) * 0.5;
            (mono, mono)
        } else {
            (left, right)
        }
    }

    /// 换曲目 / seek 之后清掉历史，别把上一处的包络带过来。
    pub fn reset(&mut self) {
        self.eq.reset();
        self.gate.reset();
        self.compressor.reset();
        self.version = 0;
        self.primed = false;
    }

    pub fn settings(&self) -> &FxSettings {
        &self.settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::params::EQ_BANDS;

    fn tone(amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|index| {
                let phase = (index as f64 / 48.0).fract() * std::f64::consts::TAU;
                phase.sin() as f32 * amplitude
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn disabled_chain_is_bit_exact() {
        let params = FxParams::new();
        let mut chain = Chain::new(48_000);
        chain.sync(&params);
        for sample in tone(0.5, 1_000) {
            assert_eq!(chain.process(sample, -sample), (sample, -sample));
        }
    }

    #[test]
    fn mono_downmix_uses_the_average() {
        let params = FxParams::new();
        params.set_enabled(true);
        params.set_mono(true);
        let mut chain = Chain::new(48_000);
        chain.sync(&params);

        let (left, right) = chain.process(0.8, 0.2);
        assert!((left - 0.5).abs() < 1e-6);
        assert_eq!(left, right);
    }

    #[test]
    fn eq_band_boost_raises_level() {
        let params = FxParams::new();
        params.set_enabled(true);
        params.set_eq_gain(5, 6.0); // 1 kHz
        let mut chain = Chain::new(48_000);
        chain.sync(&params);

        let input = tone(0.3, 24_000);
        let mut output = Vec::with_capacity(input.len());
        for sample in &input {
            let (y, _) = chain.process(*sample, *sample);
            output.push(y);
        }
        let gain = 20.0 * (rms(&output[12_000..]) / rms(&input[12_000..])).log10();
        assert!((gain - 6.0).abs() < 0.5, "1 kHz 段应抬 6 dB，实际 {gain}");
    }

    #[test]
    fn parameter_change_reaches_the_chain() {
        let params = FxParams::new();
        params.set_enabled(true);
        let mut chain = Chain::new(48_000);
        chain.sync(&params);
        assert!(chain.settings().enabled);

        params.set_eq_gain(0, 3.0);
        chain.sync(&params);
        assert_eq!(chain.settings().eq[0], 3.0);
        assert_eq!(chain.settings().eq.len(), EQ_BANDS);
    }
}
