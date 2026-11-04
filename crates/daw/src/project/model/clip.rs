//! 时间线上的一个片段：引用素材路径，自己只存位置、长度与淡化。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::envelope::{self, EnvelopePoint};
use super::fade::FadeCurve;
use super::gain::db_to_factor;
use crate::time::Frames;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub source: PathBuf,
    /// 在时间线上的起点（工程帧）。
    pub start: Frames,
    /// 从素材内部第几帧开始取（工程帧，播放时再按源采样率换算）。
    #[serde(default)]
    pub offset: Frames,
    /// 时长（工程帧）。0 表示还没探测出来，这种片段不参与混音。
    #[serde(default)]
    pub length: Frames,
    /// 淡入长度（工程帧），从片段起点算。
    #[serde(default)]
    pub fade_in: Frames,
    /// 淡出长度（工程帧），从片段末尾往前算。
    #[serde(default)]
    pub fade_out: Frames,
    /// 手设淡化的曲线形状。缺省是线性，旧工程读进来就是这个。
    #[serde(default)]
    pub fade_curve: FadeCurve,
    /// 片段内部的增益包络，位置相对片段起点。空表示不改变音量。
    #[serde(default)]
    pub envelope: Vec<EnvelopePoint>,
    #[serde(default)]
    pub gain_db: f32,
}

impl Clip {
    pub fn new(source: PathBuf, start: Frames, length: Frames) -> Self {
        Self {
            id: 0,
            source,
            start,
            offset: 0,
            length,
            fade_in: 0,
            fade_out: 0,
            fade_curve: FadeCurve::Linear,
            envelope: Vec::new(),
            gain_db: 0.0,
        }
    }

    pub fn end(&self) -> Frames {
        self.start.saturating_add(self.length)
    }

    pub fn gain_factor(&self) -> f32 {
        db_to_factor(self.gain_db)
    }

    /// 片段内第 `position` 帧的淡入淡出系数。
    ///
    /// 和导出路径的语义保持一致：两端同时生效时取更小的那个，交叉处不会叠成台阶。
    /// 曲线只管手设的淡入淡出；自动交叉淡化在混音器里另算，固定等功率。
    pub fn fade_factor(&self, position: Frames) -> f32 {
        let mut factor = 1.0f32;
        if self.fade_in > 0 && position < self.fade_in {
            factor = factor.min(self.fade_curve.gain(position as f32 / self.fade_in as f32));
        }
        if self.fade_out > 0 {
            let remaining = self.length.saturating_sub(position);
            if remaining < self.fade_out {
                factor = factor.min(
                    self.fade_curve
                        .gain(remaining as f32 / self.fade_out as f32),
                );
            }
        }
        factor.clamp(0.0, 1.0)
    }

    /// 片段内第 `position` 帧的包络系数。没有点时是 1.0。
    ///
    /// 与淡化是**相乘**关系：淡化决定怎么进出，包络决定中间怎么走。
    pub fn envelope_factor(&self, position: Frames) -> f32 {
        envelope::value_at(&self.envelope, position)
    }

    /// 混音时要乘的总系数：淡化 × 包络。片段自身的 `gain_db` 另乘。
    pub fn shape_factor(&self, position: Frames) -> f32 {
        self.fade_factor(position) * self.envelope_factor(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_in_rises_and_fade_out_falls() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.fade_in = 100;
        clip.fade_out = 100;
        assert_eq!(clip.fade_factor(0), 0.0);
        assert!((clip.fade_factor(50) - 0.5).abs() < 1e-6);
        assert_eq!(clip.fade_factor(500), 1.0);
        assert!((clip.fade_factor(950) - 0.5).abs() < 1e-6);
        assert_eq!(clip.fade_factor(1000), 0.0);
    }

    #[test]
    fn fade_curve_changes_the_shape_not_the_ends() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.fade_in = 100;
        clip.fade_curve = FadeCurve::EqualPower;

        assert_eq!(clip.fade_factor(0), 0.0, "起点仍是静音");
        assert_eq!(clip.fade_factor(100), 1.0, "淡入结束后仍是满音量");
        // 中点：sin(45°) ≈ 0.7071，比线性曲线的 0.5 高约 3 dB。
        assert!((clip.fade_factor(50) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4);
    }

    #[test]
    fn envelope_multiplies_with_the_fades() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.fade_in = 100;
        clip.envelope = vec![EnvelopePoint::new(0, 0.5), EnvelopePoint::new(1000, 0.5)];

        // 淡入中点是 0.5，包络也是 0.5，相乘得 0.25。
        assert!((clip.shape_factor(50) - 0.25).abs() < 1e-6);
        // 淡入结束之后只剩包络。
        assert!((clip.shape_factor(500) - 0.5).abs() < 1e-6);
        // 清掉包络就回到纯淡化，旧工程行为不变。
        clip.envelope.clear();
        assert!((clip.shape_factor(50) - 0.5).abs() < 1e-6);
        assert_eq!(clip.envelope_factor(50), 1.0);
    }

    #[test]
    fn fades_longer_than_the_clip_still_stay_in_range() {
        let mut clip = Clip::new("a.wav".into(), 0, 100);
        clip.fade_in = 500;
        clip.fade_out = 500;
        for position in 0..=clip.length {
            let factor = clip.fade_factor(position);
            assert!((0.0..=1.0).contains(&factor), "越界：{factor}");
        }
    }

    #[test]
    fn clip_end_saturates_instead_of_wrapping() {
        let clip = Clip::new("a.wav".into(), Frames::MAX - 10, 100);
        assert_eq!(clip.end(), Frames::MAX);
    }
}
