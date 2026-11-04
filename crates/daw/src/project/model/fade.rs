//! 淡化曲线：手设的淡入淡出按哪条曲线走。
//!
//! 交叉淡化**不**走这里：两条片段重叠时固定用等功率 `sin`，
//! 免得同一段衰减被两种曲线各算一遍，叠出个台阶来。
//!
//! 曲线是纯函数，混音、界面预览、测试共用一份。

use serde::{Deserialize, Serialize};

/// 手设淡化的曲线形状。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    /// 直线：`t`。中段掉得比直觉快，但最省事，也是旧工程的行为。
    #[default]
    Linear,
    /// 等功率：`sin(πt/2)`。中点约 -3 dB，两段不相关素材交叠时功率和恒定。
    EqualPower,
    /// S 曲线：`t²(3-2t)`。两头平、中间陡，长淡化不容易听出接缝。
    SCurve,
}

impl FadeCurve {
    pub const ALL: [FadeCurve; 3] = [Self::Linear, Self::EqualPower, Self::SCurve];

    /// 轮换到下一种：右键菜单点一次换一种。
    pub fn next(self) -> Self {
        match self {
            Self::Linear => Self::EqualPower,
            Self::EqualPower => Self::SCurve,
            Self::SCurve => Self::Linear,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "线性",
            Self::EqualPower => "等功率",
            Self::SCurve => "S 曲线",
        }
    }

    /// `t`（0..1）处的系数：0 进 0 出，越界按端点夹住。
    ///
    /// 三种曲线都满足 `gain(0) == 0`、`gain(1) == 1`，
    /// 所以换曲线不会改变淡化的起止点，只改中间的形状。
    pub fn gain(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EqualPower => (t * std::f32::consts::FRAC_PI_2).sin(),
            Self::SCurve => t * t * (3.0 - 2.0 * t),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_runs_from_silence_to_full() {
        for curve in FadeCurve::ALL {
            assert_eq!(curve.gain(0.0), 0.0, "{} 的起点应当是静音", curve.label());
            assert!(
                (curve.gain(1.0) - 1.0).abs() < 1e-6,
                "{} 的终点应当是满音量",
                curve.label()
            );
        }
    }

    #[test]
    fn curves_differ_in_the_middle() {
        assert!((FadeCurve::Linear.gain(0.5) - 0.5).abs() < 1e-6);
        assert!((FadeCurve::EqualPower.gain(0.5) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert!(
            (FadeCurve::SCurve.gain(0.5) - 0.5).abs() < 1e-6,
            "S 曲线中点仍在正中，只是两头更平"
        );
    }

    #[test]
    fn s_curve_is_flatter_at_both_ends() {
        // 前 1/10：S 曲线比直线低；后 1/10：比直线高。这就是「S」的来源。
        let t = 0.1;
        assert!(FadeCurve::SCurve.gain(t) < FadeCurve::Linear.gain(t));
        assert!(FadeCurve::SCurve.gain(1.0 - t) > FadeCurve::Linear.gain(1.0 - t));
    }

    #[test]
    fn gain_is_monotonic_and_stays_in_range() {
        for curve in FadeCurve::ALL {
            let mut previous = curve.gain(0.0);
            for step in 1..=100 {
                let value = curve.gain(step as f32 / 100.0);
                assert!(value >= previous, "{} 不该回头", curve.label());
                assert!((0.0..=1.0).contains(&value));
                previous = value;
            }
        }
    }

    #[test]
    fn out_of_range_inputs_clamp() {
        for curve in FadeCurve::ALL {
            assert_eq!(curve.gain(-1.0), 0.0);
            assert!((curve.gain(2.0) - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn cycling_visits_all_three_and_returns() {
        let mut curve = FadeCurve::default();
        let first = curve;
        let mut seen = vec![curve];
        for _ in 0..FadeCurve::ALL.len() - 1 {
            curve = curve.next();
            seen.push(curve);
        }
        assert_eq!(seen, FadeCurve::ALL.to_vec());
        assert_eq!(curve.next(), first);
    }
}
