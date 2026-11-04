//! 效果链：门 → 均衡 → 压缩 → 单声道下混。
//!
//! 顺序是有意的：先把底噪关掉，再塑形，最后控制动态；下混放最后，
//! 前面的判断都基于原始的两声道。
//!
//! 一个 [`Chain`] 就是一个实例，状态（滤波器、包络）都在自己身上：
//! 多轨里每个效果槽各建一个，彼此不共享参数也不共享历史。参数从哪来由
//! 调用方决定——播放器链路用 [`Chain::sync`] 从全局 [`FxParams`] 取，
//! 多轨用 [`Chain::apply`] 套自己那份快照。
//!
//! 效果跑在解码侧（多轨里是混音线程），不进 cpal 输出回调。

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
    ///
    /// 这是给播放器链路用的适配层：参数只有一份全局快照。多轨里每个槽有
    /// 自己的参数，走下面的 [`Chain::apply`]。
    pub fn sync(&mut self, params: &FxParams) {
        let version = params.version();
        if self.primed && version == self.version {
            return;
        }
        self.primed = true;
        self.version = version;
        self.apply(&params.settings());
    }

    /// 直接套一份参数快照。
    ///
    /// 和 `sync` 的区别只在「要不要自己判断变没变」：多实例场景下每个槽的参数
    /// 来源不同，由调用方决定何时调用，链路本身不维护版本号。
    pub fn apply(&mut self, settings: &FxSettings) {
        self.settings = *settings;
        self.eq.update(self.rate, &self.settings.eq);
        self.gate.update(&self.settings.gate);
        self.compressor.update(&self.settings.compressor);
    }

    /// 关掉时完全直通；开了但所有参数都是默认值时也只是多跑几段滤波。
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        self.process_with_detector(left, right, None)
    }

    /// 带侧链的版本。`sidechain` 是检测信号的样本，`None` 表示用自己检测。
    ///
    /// 检测信号不经过本链的均衡：侧链是另一条轨的原始信号，
    /// 拿滤过波的信号去检测，压缩量会跟着 EQ 一起变，根本没法调。
    pub fn process_with_detector(
        &mut self,
        left: f32,
        right: f32,
        sidechain: Option<(f32, f32)>,
    ) -> (f32, f32) {
        if !self.settings.enabled {
            return (left, right);
        }

        let (left, right) = if self.settings.gate.enabled {
            match sidechain {
                Some((detector_left, detector_right)) => {
                    let detector = detector_left.abs().max(detector_right.abs());
                    self.gate.process_with_detector(left, right, detector)
                }
                None => self.gate.process(left, right),
            }
        } else {
            (left, right)
        };
        let (left, right) = self.eq.process(left, right);
        let (left, right) = if self.settings.compressor.enabled {
            // 不接侧链时，压缩器检测的是自己（已经过门与均衡）的信号——
            // 这是原有的行为，改动它会让所有老工程听感变样。
            match sidechain {
                Some((detector_left, detector_right)) => {
                    let detector = detector_left.abs().max(detector_right.abs());
                    self.compressor.process_with_detector(left, right, detector)
                }
                None => self.compressor.process(left, right),
            }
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

    #[test]
    fn two_chains_do_not_share_parameters() {
        let input = tone(0.3, 8_000);

        let mut boosted = Chain::new(48_000);
        let mut plain = Chain::new(48_000);

        let mut eq = [0.0f32; EQ_BANDS];
        eq[5] = 6.0; // 1 kHz
        let settings = FxSettings {
            enabled: true,
            eq,
            ..Default::default()
        };
        boosted.apply(&settings);
        // 另一条链保持默认：给 A 加 EQ 不该让 B 也跟着变。
        plain.apply(&FxSettings::default());

        let mut differs = false;
        for sample in &input {
            let (boosted, _) = boosted.process(*sample, *sample);
            let (plain, _) = plain.process(*sample, *sample);
            assert_eq!(plain, *sample, "没套参数的那条链必须完全直通");
            differs |= (boosted - plain).abs() > 1e-6;
        }
        assert!(differs, "加了 EQ 的链输出应当与直通不同");
        assert!(!plain.settings().enabled, "参数串到另一条链上了");
    }

    #[test]
    fn a_sidechain_detector_ducks_an_otherwise_quiet_signal() {
        let settings = FxSettings {
            enabled: true,
            compressor: crate::dsp::params::CompressorSettings {
                enabled: true,
                threshold_db: -20.0,
                ratio: 8.0,
                attack_ms: 1.0,
                release_ms: 50.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut chained = Chain::new(48_000);
        chained.apply(&settings);
        let mut self_detected = Chain::new(48_000);
        self_detected.apply(&settings);

        let quiet = tone(0.02, 24_000); // -34 dBFS，自己在门限以下
        let loud = tone(0.9, 24_000); // 侧链信号很响

        let mut ducked = Vec::with_capacity(quiet.len());
        for (index, sample) in quiet.iter().enumerate() {
            let (value, _) =
                chained.process_with_detector(*sample, *sample, Some((loud[index], loud[index])));
            ducked.push(value);
        }
        let ducked_db = 20.0 * (rms(&ducked[12_000..]) / rms(&quiet[12_000..])).log10();
        assert!(
            ducked_db < -6.0,
            "侧链应当把信号压下去，实际 {ducked_db} dB"
        );

        // 同样轻的信号不接侧链时几乎原样通过。
        let mut plain = Vec::with_capacity(quiet.len());
        for sample in &quiet {
            let (value, _) = self_detected.process(*sample, *sample);
            plain.push(value);
        }
        let plain_db = 20.0 * (rms(&plain[12_000..]) / rms(&quiet[12_000..])).log10();
        assert!(
            plain_db.abs() < 1.0,
            "没有侧链时不该被压，实际 {plain_db} dB"
        );
    }

    #[test]
    fn reset_drops_the_previous_envelope() {
        let settings = FxSettings {
            enabled: true,
            compressor: crate::dsp::params::CompressorSettings {
                enabled: true,
                threshold_db: -30.0,
                ratio: 20.0,
                attack_ms: 1.0,
                release_ms: 500.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut used = Chain::new(48_000);
        used.apply(&settings);
        // 先用大信号把压缩包络压到底，重置后不该还挂着这份衰减。
        for _ in 0..48_000 {
            used.process(0.9, 0.9);
        }
        used.reset();
        used.apply(&settings);

        let mut fresh = Chain::new(48_000);
        fresh.apply(&settings);
        for _ in 0..100 {
            assert_eq!(
                used.process(0.01, 0.01),
                fresh.process(0.01, 0.01),
                "重置后的链应当与全新实例逐样本一致"
            );
        }
    }
}
