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

/// 效果槽参数的稳定名字。
///
/// 工程文件里存字符串（删槽、换效果类型都不会让曲线指到别的参数），混音线程
/// 每块求值时用 [`crate::engine::params::effect_param`] 的编号。两边靠
/// `effect_param::index_of` / `name_of` 对应，认不出来的名字按「没写自动化」处理。
///
/// 注意 `GAIN` 与轨道级 [`PARAM_GAIN`] 同名：槽参数靠 `ParamTarget::slot_id`
/// 区分，名字本身不必带前缀。
pub mod effect {
    pub const ENABLED: &str = "enabled";
    pub const THRESHOLD: &str = "threshold";
    pub const RATIO: &str = "ratio";
    pub const ATTACK: &str = "attack";
    pub const RELEASE: &str = "release";
    pub const MAKEUP: &str = "makeup";
    pub const LIMITER: &str = "limiter";
    pub const GATE_THRESHOLD: &str = "gate.threshold";
    pub const GATE_RANGE: &str = "gate.range";
    pub const GATE_ATTACK: &str = "gate.attack";
    pub const GATE_RELEASE: &str = "gate.release";
    /// 纯增益效果的增益（dB）。
    pub const GAIN: &str = "gain";
    /// EQ 段名的前缀：第 `n` 段是 `eq.<n>`。
    const EQ_PREFIX: &str = "eq.";
    /// 插件参数名的前缀：插件里 id 为 `n` 的参数是 `clap:<n>`。
    ///
    /// 名字里存插件自己的稳定 id 而不是参数表下标：换插件版本、参数顺序变了，
    /// 曲线仍然指向同一个参数。下标只在混音线程里按当前参数表临时查一次。
    const PLUGIN_PREFIX: &str = "clap:";

    /// EQ 第 `band` 段的参数名。
    pub fn eq_band(band: usize) -> String {
        format!("{EQ_PREFIX}{band}")
    }

    /// `eq.<n>` → `n`。别的名字返回 `None`。
    pub fn band_of(name: &str) -> Option<usize> {
        name.strip_prefix(EQ_PREFIX)?.parse().ok()
    }

    /// 插件参数的自动化名。
    pub fn plugin_param(id: u32) -> String {
        format!("{PLUGIN_PREFIX}{id}")
    }

    /// `clap:<id>` → 插件参数 id。别的名字返回 `None`。
    pub fn plugin_param_of(name: &str) -> Option<u32> {
        name.strip_prefix(PLUGIN_PREFIX)?.parse().ok()
    }
}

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

/// 把一段录制结果并进曲线，返回被覆盖掉的旧点数。
///
/// `points` 必须按位置递增，录制区间取首末两点。区间的旧点会被删掉——写入模式
/// 的意思就是「这一段以我这次为准」；区间之外的旧点原样保留，用户没碰的地方
/// 不该被顺手改掉。同一位置新值优先：录制值是刚做的动作。
pub fn overwrite(lane: &mut AutomationLane, points: &[AutomationPoint]) -> usize {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return 0;
    };
    let (start, end) = (first.position, last.position);
    if end < start {
        return 0;
    }
    let removed = lane
        .points
        .iter()
        .filter(|point| point.position >= start && point.position <= end)
        .count();
    let mut merged: Vec<AutomationPoint> =
        Vec::with_capacity(lane.points.len().saturating_sub(removed) + points.len());
    merged.extend(lane.points.iter().copied().filter(|p| p.position < start));
    merged.extend(points.iter().copied());
    merged.extend(lane.points.iter().copied().filter(|p| p.position > end));
    merged.sort_by_key(|point| point.position);
    // 手改文件或两次录制接缝处可能出现同一位置的两个点：留后到的那个。
    merged.dedup_by(|later, kept| {
        if later.position == kept.position {
            *kept = *later;
            true
        } else {
            false
        }
    });
    lane.points = merged;
    removed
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

    fn recorded(points: &[(Frames, f32)]) -> Vec<AutomationPoint> {
        points
            .iter()
            .map(|(position, value)| AutomationPoint::new(*position, *value))
            .collect()
    }

    #[test]
    fn a_recording_replaces_only_its_own_span() {
        // 原曲线 0..4 秒；录 1..2 秒，两端的旧点必须原样留着。
        let mut curve = lane(&[
            (0, -6.0, Curve::Linear),
            (RATE, -6.0, Curve::Linear),
            (RATE * 2, -12.0, Curve::Linear),
            (RATE * 4, -12.0, Curve::Linear),
        ]);
        let removed = overwrite(&mut curve, &recorded(&[(RATE, -30.0), (RATE * 2, -18.0)]));

        assert_eq!(removed, 2, "区间内的旧点应当被覆盖");
        assert_eq!(
            curve.points.iter().map(|p| p.position).collect::<Vec<_>>(),
            vec![0, RATE, RATE * 2, RATE * 4],
            "点的位置不该错位或重复"
        );
        assert_eq!(value_at(&curve, 0), Some(-6.0), "录制之前保持不变");
        assert_eq!(value_at(&curve, RATE), Some(-30.0), "录制区间的起点归录制");
        assert_eq!(value_at(&curve, RATE * 2), Some(-18.0), "录制区间终点同理");
        assert_eq!(value_at(&curve, RATE * 4), Some(-12.0), "录制之后保持不变");
    }

    #[test]
    fn an_empty_recording_changes_nothing() {
        let mut curve = lane(&[(0, -6.0, Curve::Linear), (RATE, -12.0, Curve::Linear)]);
        let before = curve.points.clone();
        assert_eq!(overwrite(&mut curve, &[]), 0);
        assert_eq!(curve.points, before);
    }

    #[test]
    fn a_flat_recording_flattens_the_span() {
        // 写模式：手不动，曲线在录制区间内也必须被拉平，否则听起来还是老样子。
        let mut curve = lane(&[
            (0, -6.0, Curve::Linear),
            (RATE, 0.0, Curve::Linear),
            (RATE * 2, -6.0, Curve::Linear),
        ]);
        overwrite(
            &mut curve,
            &recorded(&[(RATE / 2, -20.0), (RATE * 3 / 2, -20.0)]),
        );

        for position in [RATE / 2, RATE, RATE * 3 / 2] {
            assert_eq!(value_at(&curve, position), Some(-20.0), "位置 {position}");
        }
        assert_eq!(value_at(&curve, 0), Some(-6.0), "区间之前不受影响");
    }

    #[test]
    fn the_later_point_wins_at_the_same_position() {
        let mut curve = lane(&[(RATE, -6.0, Curve::Linear)]);
        overwrite(&mut curve, &recorded(&[(RATE, -30.0), (RATE, -3.0)]));

        assert_eq!(curve.points.len(), 1, "同一位置只该留一个点");
        assert_eq!(value_at(&curve, RATE), Some(-3.0));
    }
}
