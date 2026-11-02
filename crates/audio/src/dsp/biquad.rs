//! 二阶节：EQ、K 加权、噪声门都用它。
//!
//! 转置直接 II 型：状态只有两个，换系数时不用清历史（改增益不该「啪」一声）。
//! 系数按 RBJ cookbook 的公式算，采样率由调用方传进来。

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    /// 直通。给「这一段的增益是 0 dB」用，省掉一次乘加。
    pub(crate) fn identity() -> Self {
        Self {
            b0: 1.0,
            ..Default::default()
        }
    }

    /// 峰值（参数均衡）。`gain_db` 是这个频点的增减。
    pub(crate) fn peaking(rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (sin, cos) = (std::f32::consts::TAU * freq / rate).sin_cos();
        let alpha = sin / (2.0 * q);

        let a0 = 1.0 + alpha / a;
        Self::new(
            (1.0 + alpha * a) / a0,
            (-2.0 * cos) / a0,
            (1.0 - alpha * a) / a0,
            (-2.0 * cos) / a0,
            (1.0 - alpha / a) / a0,
        )
    }

    /// 高架：抬 / 削高频。`q` 用 0.707 时是「最大平坦」的。
    pub(crate) fn high_shelf(rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (sin, cos) = (std::f32::consts::TAU * freq / rate).sin_cos();
        let alpha = sin / (2.0 * q);
        let sqrt_a = a.sqrt();

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos + 2.0 * sqrt_a * alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos - 2.0 * sqrt_a * alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos + 2.0 * sqrt_a * alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos);
        let a2 = (a + 1.0) - (a - 1.0) * cos - 2.0 * sqrt_a * alpha;

        Self::new(b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0)
    }

    pub(crate) fn high_pass(rate: f32, freq: f32, q: f32) -> Self {
        let (sin, cos) = (std::f32::consts::TAU * freq / rate).sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self::new(
            (1.0 + cos) / 2.0 / a0,
            -(1.0 + cos) / a0,
            (1.0 + cos) / 2.0 / a0,
            -2.0 * cos / a0,
            (1.0 - alpha) / a0,
        )
    }

    fn new(b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// 只换系数、保留状态：拖 EQ 推子时不该「咔哒」一声。
    pub(crate) fn retune(&mut self, other: &Self) {
        self.b0 = other.b0;
        self.b1 = other.b1;
        self.b2 = other.b2;
        self.a1 = other.a1;
        self.a2 = other.a2;
    }

    pub(crate) fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub(crate) fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用正弦实测某个频点的增益（dB）。
    fn gain_at(filter: &mut Biquad, rate: f32, freq: f32) -> f32 {
        let mut input_power = 0.0f64;
        let mut output_power = 0.0f64;
        let frames = rate as usize;
        for index in 0..frames {
            let phase = (index as f64 * freq as f64 / rate as f64).fract() * std::f64::consts::TAU;
            let x = phase.sin() as f32;
            let y = filter.process(x);
            if index > frames / 10 {
                input_power += (x * x) as f64;
                output_power += (y * y) as f64;
            }
        }
        10.0 * (output_power / input_power).log10() as f32
    }

    #[test]
    fn peaking_band_hits_its_gain() {
        let mut filter = Biquad::peaking(48_000.0, 1_000.0, 6.0, 1.0);
        let gain = gain_at(&mut filter, 48_000.0, 1_000.0);
        assert!(
            (gain - 6.0).abs() < 0.2,
            "1 kHz 峰值应为 +6 dB，实际 {gain}"
        );
    }

    #[test]
    fn peaking_band_leaves_far_frequencies_alone() {
        let mut filter = Biquad::peaking(48_000.0, 1_000.0, 6.0, 1.0);
        let gain = gain_at(&mut filter, 48_000.0, 100.0);
        assert!(gain.abs() < 0.5, "远处不该被抬起来：{gain}");
    }

    #[test]
    fn identity_is_transparent() {
        let mut filter = Biquad::identity();
        for sample in [-1.0, -0.25, 0.0, 0.5, 1.0] {
            assert_eq!(filter.process(sample), sample);
        }
    }
}
