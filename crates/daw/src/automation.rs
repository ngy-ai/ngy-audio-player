//! 自动化求值：给定帧位置，从一条曲线里取出参数值。
//!
//! 只有纯计算，不碰工程结构、不碰线程。离线渲染与实时回放共用这一份，
//! 「听到的」和「导出的」才不会分叉——各写一套插值迟早会对不上。
//!
//! 两端之外保持端点值：自动化说的是「这一段参数怎么走」，不是会循环的包络。

use crate::project::{AutomationLane, AutomationPoint, Curve};
use crate::time::Frames;

/// 轨道推子的参数名。工程文件里存字符串，删槽、换效果都不会让指向错位。
pub const PARAM_GAIN: &str = "gain";
/// 轨道声像的参数名。
pub const PARAM_PAN: &str = "pan";

/// 求 `lane` 在 `position` 处的参数值。
///
/// 空曲线返回 `None`：没有点就是没有自动化，调用方要回落到参数的手动值，
/// 而不是当成 0——0 dB 和「没设过」是两件事。
pub fn value_at(lane: &AutomationLane, position: Frames) -> Option<f32> {
    let points = &lane.points;
    match points.len() {
        0 => None,
        1 => Some(points[0].value),
        _ => {
            // 一条曲线可能上万个点，求值又是每块都要做的事：必须二分，
            // 线性扫描在长曲线上会直接把实时路径拖垮。
            let next = points.partition_point(|point| point.position <= position);
            if next == 0 {
                return Some(points[0].value);
            }
            if next == points.len() {
                return Some(points[points.len() - 1].value);
            }
            Some(interpolate(&points[next - 1], &points[next], position))
        }
    }
}

/// 两个相邻点之间的取值。曲线类型由**左边**那个点决定。
fn interpolate(from: &AutomationPoint, to: &AutomationPoint, position: Frames) -> f32 {
    let span = to.position.saturating_sub(from.position);
    if span == 0 {
        // 两个点落在同一帧（手改过的工程可能出现）：以后一个为准，
        // 至少是个确定的结果，不会除以零。
        return to.value;
    }
    let t = position.saturating_sub(from.position) as f64 / span as f64;
    match from.curve {
        Curve::Hold => from.value,
        Curve::Linear => lerp(from.value, to.value, t),
        Curve::Exponential => geometric(from.value, to.value, t),
    }
}

fn lerp(from: f32, to: f32, t: f64) -> f32 {
    (f64::from(from) + (f64::from(to) - f64::from(from)) * t) as f32
}

/// 指数过渡：两端同号且都非零时按倍数等分，否则退回直线。
///
/// 音量这类量存的是 dB，直线插值听感上会「先慢后快」；按倍数走才是等距的听感变化。
/// 一端是 0 或两端换号时没有倍数可讲，退回直线比去取对数得到 NaN 强。
fn geometric(from: f32, to: f32, t: f64) -> f32 {
    if from == 0.0 || to == 0.0 || from.signum() != to.signum() {
        return lerp(from, to, t);
    }
    let ratio = (f64::from(to) / f64::from(from)).powf(t);
    (f64::from(from) * ratio) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::ParamTarget;

    const RATE: Frames = 48_000;

    fn lane(points: &[(Frames, f32, Curve)]) -> AutomationLane {
        let mut lane = AutomationLane::new(1, ParamTarget::track_param(1, "gain"));
        lane.points = points
            .iter()
            .map(|(position, value, curve)| AutomationPoint {
                position: *position,
                value: *value,
                curve: *curve,
            })
            .collect();
        lane
    }

    #[test]
    fn an_empty_lane_has_no_value() {
        assert_eq!(value_at(&lane(&[]), 0), None, "没点就是没有自动化");
    }

    #[test]
    fn a_single_point_holds_everywhere() {
        let curve = lane(&[(RATE, -6.0, Curve::Linear)]);
        for position in [0, RATE / 2, RATE, RATE * 10] {
            assert_eq!(value_at(&curve, position), Some(-6.0));
        }
    }

    #[test]
    fn linear_midpoint_is_exact() {
        let curve = lane(&[(0, -60.0, Curve::Linear), (RATE, 0.0, Curve::Linear)]);
        let middle = value_at(&curve, RATE / 2).unwrap();
        assert!(
            (middle - -30.0).abs() < 1e-6,
            "线性中点应当是 -30 dB，实际 {middle}"
        );
    }

    #[test]
    fn hold_keeps_the_previous_value() {
        let curve = lane(&[(0, -60.0, Curve::Hold), (RATE, 0.0, Curve::Hold)]);
        assert_eq!(value_at(&curve, 0), Some(-60.0));
        assert_eq!(value_at(&curve, RATE / 2), Some(-60.0), "Hold 不插值");
        assert_eq!(value_at(&curve, RATE), Some(0.0), "到了下一帧才换值");
    }

    #[test]
    fn exponential_steps_by_ratio() {
        // 线性增益 0.5 → 1.0 的几何中点应落在 √0.5（约 -3.01 dB）。
        let curve = lane(&[
            (0, 0.5, Curve::Exponential),
            (RATE, 1.0, Curve::Exponential),
        ]);
        let middle = value_at(&curve, RATE / 2).unwrap();
        assert!(
            (middle - 0.5f32.sqrt()).abs() < 1e-6,
            "指数中点应当是 √0.5，实际 {middle}"
        );
    }

    #[test]
    fn exponential_falls_back_to_linear_around_zero() {
        // 0 → -6 没有倍数可讲，退回直线，至少不产生 NaN。
        let curve = lane(&[
            (0, 0.0, Curve::Exponential),
            (RATE, -6.0, Curve::Exponential),
        ]);
        let middle = value_at(&curve, RATE / 2).unwrap();
        assert!(middle.is_finite());
        assert!((middle - -3.0).abs() < 1e-6, "实际 {middle}");
    }

    #[test]
    fn outside_the_points_the_edges_hold() {
        let curve = lane(&[(RATE, -12.0, Curve::Linear), (RATE * 2, 0.0, Curve::Linear)]);
        assert_eq!(value_at(&curve, 0), Some(-12.0), "第一个点之前取首值");
        assert_eq!(
            value_at(&curve, RATE * 5),
            Some(0.0),
            "最后一个点之后取末值"
        );
    }

    #[test]
    fn the_left_point_picks_the_curve() {
        // 第一段 Hold，第二段 Linear：拐点之后才开始插值。
        let curve = lane(&[
            (0, -60.0, Curve::Hold),
            (RATE, 0.0, Curve::Linear),
            (RATE * 2, -60.0, Curve::Linear),
        ]);
        assert_eq!(value_at(&curve, RATE / 2), Some(-60.0));
        let middle = value_at(&curve, RATE * 3 / 2).unwrap();
        assert!((middle - -30.0).abs() < 1e-6, "实际 {middle}");
    }

    #[test]
    fn duplicate_positions_do_not_divide_by_zero() {
        let curve = lane(&[(RATE, -6.0, Curve::Linear), (RATE, 0.0, Curve::Linear)]);
        assert_eq!(value_at(&curve, RATE), Some(0.0), "以后一个点为准");
    }
}
