//! 片段增益包络：片段内部的音量随时间变化。
//!
//! 点位置相对**片段起点**，值是增益系数（0..2，即 -inf..+6 dB）。
//! 它和 `fade_in` / `fade_out` 是相乘关系，不互相替代：淡化管两头怎么进出声，
//! 包络管中间怎么走；合并成一套会丢掉「淡入的同时整体压低」这种写法。
//!
//! 没有点时系数恒为 1.0，旧工程读进来听感不变。
//! 两端之外保持端点值，与自动化一致：包络不是会循环的 LFO。

use serde::{Deserialize, Serialize};

use crate::time::Frames;

/// 包络系数的上限（+6 dB）。超过这个数基本是手滑，不是故意。
pub const MAX_ENVELOPE: f32 = 2.0;

/// 包络上的一个点。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvelopePoint {
    /// 相对片段起点的位置（工程帧）。
    pub position: Frames,
    /// 增益系数，0..2。
    pub value: f32,
}

impl EnvelopePoint {
    pub fn new(position: Frames, value: f32) -> Self {
        Self {
            position,
            value: value.clamp(0.0, MAX_ENVELOPE),
        }
    }
}

/// 求包络在第 `position` 帧的系数。没有点就是 1.0（不动音量）。
///
/// 点可能上千（用户画得很细），这里二分：混音每块都要按帧问一遍，
/// 线性扫描会把实时路径拖垮。
pub fn value_at(points: &[EnvelopePoint], position: Frames) -> f32 {
    match points.len() {
        0 => 1.0,
        1 => points[0].value,
        _ => {
            let next = points.partition_point(|point| point.position <= position);
            if next == 0 {
                return points[0].value;
            }
            if next == points.len() {
                return points[points.len() - 1].value;
            }
            let (from, to) = (points[next - 1], points[next]);
            let span = to.position.saturating_sub(from.position);
            if span == 0 {
                // 同一帧两个点：以后一个为准，至少不会除零。
                return to.value;
            }
            let t = position.saturating_sub(from.position) as f32 / span as f32;
            from.value + (to.value - from.value) * t
        }
    }
}

/// 按切点把包络分成左右两段，右段的相对位置平移到新的片段起点。
///
/// 两段都在切点补一个插值点：不补的话左段末尾、右段开头都没有点，
/// 按「两端之外取端点值」的规则延展，切完立刻多出一个跳变。
pub fn split(points: &[EnvelopePoint], at: Frames) -> (Vec<EnvelopePoint>, Vec<EnvelopePoint>) {
    if points.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let cut = value_at(points, at);

    let mut left: Vec<EnvelopePoint> = points
        .iter()
        .copied()
        .filter(|point| point.position < at)
        .collect();
    left.push(EnvelopePoint::new(at, cut));

    let mut right = Vec::with_capacity(points.len() + 1);
    right.push(EnvelopePoint::new(0, cut));
    right.extend(
        points
            .iter()
            .filter(|point| point.position > at)
            .map(|point| EnvelopePoint::new(point.position.saturating_sub(at), point.value)),
    );

    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(raw: &[(Frames, f32)]) -> Vec<EnvelopePoint> {
        raw.iter()
            .map(|(position, value)| EnvelopePoint::new(*position, *value))
            .collect()
    }

    #[test]
    fn an_empty_envelope_does_not_change_the_gain() {
        for position in [0, 100, 10_000] {
            assert_eq!(value_at(&[], position), 1.0);
        }
    }

    #[test]
    fn a_single_point_holds_everywhere() {
        let envelope = points(&[(500, 0.5)]);
        assert_eq!(value_at(&envelope, 0), 0.5);
        assert_eq!(value_at(&envelope, 5_000), 0.5);
    }

    #[test]
    fn two_points_interpolate_linearly() {
        let envelope = points(&[(0, 1.0), (1000, 0.0)]);
        assert_eq!(value_at(&envelope, 0), 1.0);
        assert!((value_at(&envelope, 500) - 0.5).abs() < 1e-6);
        assert_eq!(value_at(&envelope, 1000), 0.0);
    }

    #[test]
    fn positions_outside_the_points_hold_the_edges() {
        let envelope = points(&[(100, 0.25), (200, 2.0)]);
        assert_eq!(value_at(&envelope, 0), 0.25);
        assert_eq!(value_at(&envelope, 9000), 2.0);
    }

    #[test]
    fn values_are_clamped_when_built() {
        assert_eq!(EnvelopePoint::new(0, 5.0).value, MAX_ENVELOPE);
        assert_eq!(EnvelopePoint::new(0, -1.0).value, 0.0);
    }

    #[test]
    fn splitting_carries_the_value_across_the_cut() {
        let envelope = points(&[(0, 1.0), (1000, 0.0)]);
        let (left, right) = split(&envelope, 400);

        // 切点处的值两边都得是同一个，否则切完会跳。
        assert!((value_at(&left, 400) - 0.6).abs() < 1e-6);
        assert!((value_at(&right, 0) - 0.6).abs() < 1e-6);
        assert_eq!(left.last().unwrap().position, 400);
        assert_eq!(right.first().unwrap().position, 0);
        // 右段的点要平移到新的起点：原来的 1000 变成 600。
        assert_eq!(right.last().unwrap().position, 600);
    }

    #[test]
    fn splitting_an_empty_envelope_gives_empty_halves() {
        let (left, right) = split(&[], 100);
        assert!(left.is_empty() && right.is_empty());
    }
}
