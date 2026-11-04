//! 动态处理：压缩 / 限幅、噪声门。
//!
//! 都是「电平检测 + 增益平滑」：峰值检测取左右较大者（立体声联动），
//! 增益在 dB 域做一阶平滑，避免抽吸感。没有前视（look-ahead），
//! 所以严格来说不是母带级限幅器——播放器场景够用。

use super::params::{CompressorSettings, GateSettings};

/// 一阶平滑系数：时间常数 `ms` 在 `rate` 采样率下每样本走多远。
fn coefficient(rate: f32, ms: f32) -> f32 {
    if ms <= 0.0 {
        return 1.0;
    }
    let samples = (rate * ms / 1000.0).max(1.0);
    1.0 - (-1.0 / samples).exp()
}

fn amplitude_db(amplitude: f32) -> f32 {
    if amplitude <= 1e-9 {
        -120.0
    } else {
        20.0 * amplitude.log10()
    }
}

fn db_amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub(crate) struct Compressor {
    rate: f32,
    attack: f32,
    release: f32,
    threshold_db: f32,
    ratio: f32,
    makeup: f32,
    limiter: bool,
    /// 当前增益衰减（dB，<= 0）。
    reduction_db: f32,
}

impl Compressor {
    pub(crate) fn new(rate: f32) -> Self {
        let mut compressor = Self {
            rate,
            attack: coefficient(rate, 10.0),
            release: coefficient(rate, 120.0),
            threshold_db: -18.0,
            ratio: 2.0,
            makeup: 1.0,
            limiter: false,
            reduction_db: 0.0,
        };
        compressor.update(&CompressorSettings::default());
        compressor
    }

    pub(crate) fn update(&mut self, settings: &CompressorSettings) {
        // 限幅模式：比例当作无穷大、攻击取 0（即时）。
        // 没有前视时攻击必须即时，否则起音那几个样本一定会冲过天花板。
        let (attack_ms, ratio) = if settings.limiter {
            (0.0, f32::INFINITY)
        } else {
            (settings.attack_ms, settings.ratio.max(1.0))
        };
        self.attack = coefficient(self.rate, attack_ms);
        self.release = coefficient(self.rate, settings.release_ms);
        self.threshold_db = settings.threshold_db;
        self.ratio = ratio;
        self.makeup = db_amplitude(settings.makeup_db);
        self.limiter = settings.limiter;
    }

    pub(crate) fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let detector = left.abs().max(right.abs());
        self.process_with_detector(left, right, detector)
    }

    /// `detector` 是检测信号的线性幅度。侧链时传另一条轨的电平，
    /// 被处理的仍然是 `left` / `right`。
    pub(crate) fn process_with_detector(
        &mut self,
        left: f32,
        right: f32,
        detector: f32,
    ) -> (f32, f32) {
        let level_db = amplitude_db(detector);

        // 增益计算机：超过门限的部分按比例压掉（限幅模式下全压）。
        let over = level_db - self.threshold_db;
        let target = if over > 0.0 {
            if self.limiter {
                -over
            } else {
                -over * (1.0 - 1.0 / self.ratio)
            }
        } else {
            0.0
        };

        // 压得快、放得慢：这是压缩器听感的来源。
        let smooth = if target < self.reduction_db {
            self.attack
        } else {
            self.release
        };
        self.reduction_db += (target - self.reduction_db) * smooth;

        let gain = db_amplitude(self.reduction_db) * self.makeup;
        (left * gain, right * gain)
    }

    pub(crate) fn reset(&mut self) {
        self.reduction_db = 0.0;
    }
}

pub(crate) struct Gate {
    rate: f32,
    attack: f32,
    release: f32,
    threshold_db: f32,
    /// 关闭时的线性增益。
    closed_gain: f32,
    gain: f32,
}

impl Gate {
    pub(crate) fn new(rate: f32) -> Self {
        let mut gate = Self {
            rate,
            attack: coefficient(rate, 5.0),
            release: coefficient(rate, 150.0),
            threshold_db: -60.0,
            closed_gain: db_amplitude(-12.0),
            gain: 1.0,
        };
        gate.update(&GateSettings::default());
        gate
    }

    pub(crate) fn update(&mut self, settings: &GateSettings) {
        self.attack = coefficient(self.rate, settings.attack_ms);
        self.release = coefficient(self.rate, settings.release_ms);
        self.threshold_db = settings.threshold_db;
        self.closed_gain = db_amplitude(-settings.range_db);
    }

    pub(crate) fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let detector = left.abs().max(right.abs());
        self.process_with_detector(left, right, detector)
    }

    /// `detector` 是检测信号的线性幅度。侧链时传另一条轨的电平，
    /// 被处理的仍然是 `left` / `right`。
    pub(crate) fn process_with_detector(
        &mut self,
        left: f32,
        right: f32,
        detector: f32,
    ) -> (f32, f32) {
        let level_db = amplitude_db(detector);
        let target = if level_db < self.threshold_db {
            self.closed_gain
        } else {
            1.0
        };
        // 开得快（别削掉字头）、关得慢（别在尾音里抖）。
        let smooth = if target > self.gain {
            self.attack
        } else {
            self.release
        };
        self.gain += (target - self.gain) * smooth;
        (left * self.gain, right * self.gain)
    }

    pub(crate) fn reset(&mut self) {
        self.gain = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
    }

    fn tone(amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|index| {
                let phase = (index as f64 / 48.0).fract() * std::f64::consts::TAU;
                phase.sin() as f32 * amplitude
            })
            .collect()
    }

    #[test]
    fn compressor_pulls_loud_signal_down() {
        let mut compressor = Compressor::new(48_000.0);
        compressor.update(&CompressorSettings {
            enabled: true,
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 1.0,
            release_ms: 50.0,
            makeup_db: 0.0,
            limiter: false,
        });

        let input = tone(0.5, 24_000); // -6 dBFS
        let mut output = Vec::with_capacity(input.len());
        for sample in &input {
            let (y, _) = compressor.process(*sample, *sample);
            output.push(y);
        }

        // -6 dBFS 超过 -20 dB 门限 14 dB，4:1 应该压掉 10.5 dB。
        let gain_db = 20.0 * (rms(&output) / rms(&input)).log10();
        assert!(
            (gain_db + 10.5).abs() < 1.5,
            "增益衰减应约 10.5 dB，实际 {gain_db}"
        );
    }

    #[test]
    fn quiet_signal_passes_through() {
        let mut compressor = Compressor::new(48_000.0);
        compressor.update(&CompressorSettings {
            threshold_db: -20.0,
            ..CompressorSettings::default()
        });
        let input = tone(0.01, 4_800); // -40 dBFS
        for sample in &input {
            let (y, _) = compressor.process(*sample, *sample);
            assert!((y - sample).abs() < 1e-4);
        }
    }

    #[test]
    fn limiter_holds_the_ceiling() {
        let mut compressor = Compressor::new(48_000.0);
        compressor.update(&CompressorSettings {
            threshold_db: -6.0,
            limiter: true,
            attack_ms: 0.2,
            release_ms: 50.0,
            ..CompressorSettings::default()
        });

        let input = tone(1.0, 48_000);
        let mut peak = 0.0f32;
        for sample in &input {
            let (y, _) = compressor.process(*sample, *sample);
            peak = peak.max(y.abs());
        }
        // 没有前视，起音那一两个样本会略微过冲；稳态必须压在 -6 dB 附近。
        assert!(peak < 0.6, "限幅后峰值应低于 -4 dBFS，实际 {peak}");
    }

    #[test]
    fn gate_closes_below_threshold() {
        let mut gate = Gate::new(48_000.0);
        gate.update(&GateSettings {
            enabled: true,
            threshold_db: -40.0,
            range_db: 20.0,
            attack_ms: 1.0,
            release_ms: 20.0,
        });

        let input = tone(0.001, 48_000); // -60 dBFS，低于门限
        let mut output = Vec::with_capacity(input.len());
        for sample in &input {
            let (y, _) = gate.process(*sample, *sample);
            output.push(y);
        }
        let gain_db =
            20.0 * (rms(&output[output.len() / 2..]) / rms(&input[input.len() / 2..])).log10();
        assert!(
            (gain_db + 20.0).abs() < 1.0,
            "门限下应衰减 20 dB，实际 {gain_db}"
        );
    }
}
