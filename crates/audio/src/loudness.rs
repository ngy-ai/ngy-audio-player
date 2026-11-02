//! EBU R128 响度与真峰值测量。
//!
//! 这个模块跑在**音频回调**里，所以：不分配、不加锁、不做 IO。所有缓冲在
//! [`Meter::new`] 里一次分配好，之后只做算术。
//!
//! 实现范围：
//!
//! * K 加权用 RBJ 双二阶近似 BS.1770 的两级滤波器（高架 +4 dB / 1.7 kHz，
//!   高通 38 Hz）——系数按实际设备采样率算，不写死 48k；
//! * 瞬时（400 ms）/ 短时（3 s）按 100 ms 步长滑窗；
//! * 积分响度按「400 ms 块、100 ms 重叠」收集，再做 -70 LUFS 绝对门限与
//!   -10 LU 相对门限；
//! * 真峰值用 4 倍 Catmull-Rom 插值估样本间峰值（BS.1770 的规范做法是
//!   4 倍过采样 + 指定 FIR，这里用三次插值近似，误差在 0.1 dB 量级）。

/// 每 100 ms 产出一组读数。
const STEP_MS: u32 = 100;
/// 瞬时响度窗口。
const MOMENTARY_STEPS: usize = 4;
/// 短时响度窗口。
const SHORT_TERM_STEPS: usize = 30;
/// 环形缓冲容量：短时窗口是最大的消费者，留两倍余量。
const HISTORY: usize = 32;
/// 积分统计最多保留 4 小时（100 ms 一块）。再长也不影响听感判断。
const MAX_BLOCKS: usize = 4 * 60 * 60 * 10;

/// 一次测量结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// 瞬时响度（LUFS）。
    pub momentary: f32,
    /// 短时响度（LUFS）。
    pub short_term: f32,
    /// 积分响度（LUFS）。
    pub integrated: f32,
    /// 本块的样本峰值（dBFS）。
    pub peak: f32,
    /// 本块的真峰值（dBTP）。
    pub true_peak: f32,
}

impl Default for Reading {
    fn default() -> Self {
        Self::SILENT
    }
}

impl Reading {
    /// 没有任何信号时的读数：用 -inf 表示，界面上显示成「—」。
    pub const SILENT: Self = Self {
        momentary: f32::NEG_INFINITY,
        short_term: f32::NEG_INFINITY,
        integrated: f32::NEG_INFINITY,
        peak: f32::NEG_INFINITY,
        true_peak: f32::NEG_INFINITY,
    };
}

/// 二阶节（转置直接 II 型）。左右声道各持有一份状态。
#[derive(Clone, Copy, Debug, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn high_shelf(rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w = std::f32::consts::TAU * freq / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let sqrt_a = a.sqrt();

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos + 2.0 * sqrt_a * alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos - 2.0 * sqrt_a * alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos + 2.0 * sqrt_a * alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos);
        let a2 = (a + 1.0) - (a - 1.0) * cos - 2.0 * sqrt_a * alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn high_pass(rate: f32, freq: f32, q: f32) -> Self {
        let w = std::f32::consts::TAU * freq / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 + cos) / 2.0 / a0,
            b1: -(1.0 + cos) / a0,
            b2: (1.0 + cos) / 2.0 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// K 加权的两级滤波器，左右声道独立状态。
struct KWeighting {
    shelf: [Biquad; 2],
    high_pass: [Biquad; 2],
}

impl KWeighting {
    fn new(rate: f32) -> Self {
        // 数值取自 BS.1770 的模拟原型：高架在 1.7 kHz 抬 +4 dB，
        // 高通在 38 Hz 切掉次声。
        Self {
            shelf: [
                Biquad::high_shelf(rate, 1681.97, 4.0, std::f32::consts::FRAC_1_SQRT_2),
                Biquad::high_shelf(rate, 1681.97, 4.0, std::f32::consts::FRAC_1_SQRT_2),
            ],
            high_pass: [
                Biquad::high_pass(rate, 38.13, 0.5),
                Biquad::high_pass(rate, 38.13, 0.5),
            ],
        }
    }

    fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let l = self.high_pass[0].process(self.shelf[0].process(left));
        let r = self.high_pass[1].process(self.shelf[1].process(right));
        (l, r)
    }

    fn reset(&mut self) {
        for filter in self.shelf.iter_mut().chain(self.high_pass.iter_mut()) {
            filter.reset();
        }
    }
}

/// 4 倍过采样的真峰值检测。
///
/// 每个相位是一条 13 抽头的加窗 sinc（Hann 窗），系数在 `new` 里算一次。
/// 三次插值（Catmull-Rom）在 fs/4 这样的信号上会把样本间峰值低估 1 dB，
/// 而真峰值的意义恰恰是抓这 1 dB，所以这里用正经的滤波器。
const TRUE_PEAK_TAPS: usize = 13;
const TRUE_PEAK_PHASES: [f32; 3] = [0.25, 0.5, 0.75];

struct TruePeak {
    /// 每个声道最近 `TRUE_PEAK_TAPS` 个样本，`[0]` 是最新的。
    history: [[f32; TRUE_PEAK_TAPS]; 2],
    filled: usize,
    coefficients: [[f32; TRUE_PEAK_TAPS]; 3],
    block_peak: f32,
}

impl TruePeak {
    fn new() -> Self {
        let centre = (TRUE_PEAK_TAPS - 1) as f32 / 2.0;
        let mut coefficients = [[0.0; TRUE_PEAK_TAPS]; 3];
        for (phase, fraction) in TRUE_PEAK_PHASES.iter().enumerate() {
            let mut taps = [0.0f32; TRUE_PEAK_TAPS];
            let mut sum = 0.0;
            for (index, tap) in taps.iter_mut().enumerate() {
                let x = index as f32 - centre + fraction;
                let sinc = if x.abs() < 1e-6 {
                    1.0
                } else {
                    let value = std::f32::consts::PI * x;
                    value.sin() / value
                };
                let window = 0.5 * (1.0 + (std::f32::consts::PI * x / (centre + 1.0)).cos());
                *tap = sinc * window;
                sum += *tap;
            }
            // 归一化：不归一的话直流会被截断误差拉低，峰值读数整体偏小。
            for tap in &mut taps {
                *tap /= sum;
            }
            coefficients[phase] = taps;
        }

        Self {
            history: [[0.0; TRUE_PEAK_TAPS]; 2],
            filled: 0,
            coefficients,
            block_peak: 0.0,
        }
    }

    fn push(&mut self, left: f32, right: f32) {
        for (history, sample) in self.history.iter_mut().zip([left, right]) {
            history.copy_within(0..TRUE_PEAK_TAPS - 1, 1);
            history[0] = sample;
        }
        if self.filled < TRUE_PEAK_TAPS {
            self.filled += 1;
            return;
        }

        for taps in &self.coefficients {
            let mut l = 0.0f32;
            let mut r = 0.0f32;
            for (index, tap) in taps.iter().enumerate() {
                l += self.history[0][index] * tap;
                r += self.history[1][index] * tap;
            }
            self.block_peak = self.block_peak.max(l.abs()).max(r.abs());
        }
    }

    fn reset(&mut self) {
        self.history = [[0.0; TRUE_PEAK_TAPS]; 2];
        self.filled = 0;
        self.block_peak = 0.0;
    }
}

/// 响度表。
pub struct Meter {
    k_weight: KWeighting,
    step_frames: usize,
    step_count: usize,
    /// 当前 100 ms 块内 `l² + r²` 的累积。
    step_power: f64,
    /// 已完成的 100 ms 块功率，环形。
    powers: [f32; HISTORY],
    head: usize,
    /// 总共产出的块数（用于判断环形里有效多少格）。
    produced: usize,
    /// 400 ms 块响度，积分门限用。
    blocks: Vec<f32>,
    peak: f32,
    true_peak: TruePeak,
    reading: Reading,
}

impl Meter {
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(8_000);
        Self {
            k_weight: KWeighting::new(rate as f32),
            step_frames: (rate as usize * STEP_MS as usize / 1000).max(1),
            step_count: 0,
            step_power: 0.0,
            powers: [0.0; HISTORY],
            head: 0,
            produced: 0,
            blocks: Vec::with_capacity(MAX_BLOCKS),
            peak: 0.0,
            true_peak: TruePeak::new(),
            reading: Reading::SILENT,
        }
    }

    /// 喂一帧立体声。每凑满 100 ms 返回一次读数，否则返回 `None`。
    pub fn push(&mut self, left: f32, right: f32) -> Option<Reading> {
        let (l, r) = self.k_weight.process(left, right);
        self.step_power += (l * l + r * r) as f64;
        self.step_count += 1;
        self.peak = self.peak.max(left.abs()).max(right.abs());
        self.true_peak.push(left, right);

        if self.step_count < self.step_frames {
            return None;
        }

        let power = (self.step_power / self.step_count as f64) as f32;
        self.powers[self.head] = power;
        self.head = (self.head + 1) % HISTORY;
        self.produced += 1;

        let momentary = loudness(self.mean_power(MOMENTARY_STEPS));
        let short_term = loudness(self.mean_power(SHORT_TERM_STEPS));

        if self.blocks.len() < MAX_BLOCKS && momentary.is_finite() {
            self.blocks.push(momentary);
        }
        let integrated = self.integrated();

        self.reading = Reading {
            momentary,
            short_term,
            integrated,
            peak: amplitude_db(self.peak),
            true_peak: amplitude_db(self.true_peak.block_peak.max(self.peak)),
        };

        self.step_count = 0;
        self.step_power = 0.0;
        self.peak = 0.0;
        self.true_peak.block_peak = 0.0;
        Some(self.reading)
    }

    pub fn reading(&self) -> Reading {
        self.reading
    }

    /// seek / 切歌之后调用：不清 `integrated` 就变成「整场播放」的积分，
    /// 换一首曲子读数还停在上一首。
    pub fn reset(&mut self) {
        self.k_weight.reset();
        self.step_count = 0;
        self.step_power = 0.0;
        self.powers = [0.0; HISTORY];
        self.head = 0;
        self.produced = 0;
        self.blocks.clear();
        self.peak = 0.0;
        self.true_peak.reset();
        self.reading = Reading::SILENT;
    }

    /// 最近 `count` 个 100 ms 块的平均功率。块数不够时只用已有的。
    fn mean_power(&self, count: usize) -> f32 {
        let available = self.produced.min(HISTORY).min(count);
        if available == 0 {
            return 0.0;
        }
        let mut sum = 0.0f64;
        for offset in 0..available {
            let index = (self.head + HISTORY - 1 - offset) % HISTORY;
            sum += self.powers[index] as f64;
        }
        (sum / available as f64) as f32
    }

    /// 两级门限后的积分响度。
    fn integrated(&self) -> f32 {
        // 绝对门限：-70 LUFS 以下视为静音块。
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for value in &self.blocks {
            if *value > -70.0 {
                sum += power_of(*value);
                count += 1;
            }
        }
        if count == 0 {
            return f32::NEG_INFINITY;
        }
        let absolute_mean = sum / count as f64;

        // 相对门限：比「过了绝对门限的平均」低 10 LU 以上的块不计入。
        let threshold = 10.0 * absolute_mean.log10() - 10.0;
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for value in &self.blocks {
            if *value > -70.0 && *value as f64 > threshold {
                sum += power_of(*value);
                count += 1;
            }
        }
        if count == 0 {
            return f32::NEG_INFINITY;
        }
        loudness((sum / count as f64) as f32)
    }
}

/// 功率 → LUFS。`-0.691` 是 BS.1770 里 997 Hz 正弦的校准常数。
fn loudness(power: f32) -> f32 {
    if power <= 0.0 {
        return f32::NEG_INFINITY;
    }
    -0.691 + 10.0 * power.log10()
}

/// 响度 → 线性功率。`loudness()` 里减掉的 -0.691 在这里加回来，
/// 否则积分值会比瞬时值整整低 0.7 LU。
fn power_of(lufs: f32) -> f64 {
    10f64.powf((lufs as f64 + 0.691) / 10.0)
}

/// 幅度 → dBFS。0 也返回 -inf，界面上显示成「—」。
fn amplitude_db(amplitude: f32) -> f32 {
    if amplitude <= 0.0 {
        return f32::NEG_INFINITY;
    }
    20.0 * amplitude.log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成 `seconds` 秒、振幅 `amplitude`、频率 `freq` 的正弦（双声道相同）。
    ///
    /// 相位用 f64 且按周期取余：f32 在几十万个样本之后已经分辨不出 2π 的零头，
    /// 直接乘出来的「正弦」是噪声，会把这个测试变成随机数。
    fn sine(rate: u32, seconds: f32, freq: f32, amplitude: f32) -> Vec<f32> {
        let frames = (rate as f32 * seconds) as usize;
        let step = freq as f64 / rate as f64;
        let mut out = Vec::with_capacity(frames * 2);
        for index in 0..frames {
            let phase = (index as f64 * step).fract() * std::f64::consts::TAU;
            let value = phase.sin() as f32 * amplitude;
            out.push(value);
            out.push(value);
        }
        out
    }

    fn feed(meter: &mut Meter, samples: &[f32]) -> Vec<Reading> {
        let mut readings = Vec::new();
        for frame in samples.chunks_exact(2) {
            if let Some(reading) = meter.push(frame[0], frame[1]) {
                readings.push(reading);
            }
        }
        readings
    }

    #[test]
    fn silence_reads_as_negative_infinity() {
        let mut meter = Meter::new(48_000);
        let readings = feed(&mut meter, &vec![0.0; 48_000 * 2]);
        assert!(!readings.is_empty());
        for reading in readings {
            assert_eq!(reading.momentary, f32::NEG_INFINITY);
            assert_eq!(reading.integrated, f32::NEG_INFINITY);
            assert_eq!(reading.peak, f32::NEG_INFINITY);
        }
    }

    #[test]
    fn six_db_more_signal_is_six_lu_more() {
        let quiet = sine(48_000, 1.0, 997.0, 0.1);
        let loud = sine(48_000, 1.0, 997.0, 0.2);

        let mut quiet_meter = Meter::new(48_000);
        let quiet_readings = feed(&mut quiet_meter, &quiet);
        let mut loud_meter = Meter::new(48_000);
        let loud_readings = feed(&mut loud_meter, &loud);

        let quiet = quiet_readings.last().unwrap().integrated;
        let loud = loud_readings.last().unwrap().integrated;
        assert!((loud - quiet - 6.0206).abs() < 0.1, "{quiet} → {loud}");
    }

    #[test]
    fn one_khz_sine_matches_bs1770_calibration() {
        // BS.1770 的标定点：单声道 997 Hz、0 dBFS 的正弦读 -3.01 LUFS。
        // 这里的 K 加权用 RBJ 双二阶近似，在 1 kHz 处与规范系数差 0.2 dB 以内，
        // 所以只卡 0.6 LU 的容差。
        let samples = sine(48_000, 4.0, 997.0, 1.0);
        let mut meter = Meter::new(48_000);
        let mut integrated = f32::NEG_INFINITY;
        for frame in samples.chunks_exact(2) {
            if let Some(reading) = meter.push(frame[0], 0.0) {
                integrated = reading.integrated;
            }
        }
        assert!(
            (integrated + 3.01).abs() < 0.6,
            "单声道 1 kHz 满幅正弦的积分响度应接近 -3 LUFS，实际 {integrated}"
        );
    }

    #[test]
    fn true_peak_catches_inter_sample_overs() {
        // fs/4 的正弦、初相 45°：样本点都在 ±0.707，但波形真的碰到 ±1。
        let rate = 48_000u32;
        let mut meter = Meter::new(rate);
        let mut peak = f32::NEG_INFINITY;
        let mut true_peak = f32::NEG_INFINITY;
        for index in 0..rate / 2 {
            let phase = std::f64::consts::TAU * (index as f64 / 4.0) + std::f64::consts::FRAC_PI_4;
            let value = phase.sin() as f32;
            if let Some(reading) = meter.push(value, value) {
                peak = peak.max(reading.peak);
                true_peak = true_peak.max(reading.true_peak);
            }
        }
        assert!((peak + 3.01).abs() < 0.3, "样本峰值应在 -3 dB 附近：{peak}");
        assert!(
            true_peak > -0.5,
            "真峰值应抓到样本间的那 3 dB：{true_peak} vs 样本峰值 {peak}"
        );
        assert!(
            true_peak > peak + 2.0,
            "真峰值与样本峰值差得太小：{true_peak}"
        );
    }

    #[test]
    fn reset_clears_integrated_loudness() {
        let mut meter = Meter::new(48_000);
        feed(&mut meter, &sine(48_000, 1.0, 997.0, 0.5));
        assert!(meter.reading().integrated.is_finite());
        meter.reset();
        assert_eq!(meter.reading().integrated, f32::NEG_INFINITY);
    }
}
