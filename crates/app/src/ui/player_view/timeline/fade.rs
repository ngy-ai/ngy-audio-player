//! 淡化：吸附后的落点（工程帧）→ 长度的换算，以及片段上那条曲线怎么画。
//!
//! 抽成纯函数，边界（片段外、零长度、极端缩放）才好测。像素 → 帧这一步在视图里做：
//! 吸附要用整份工程的上下文，纯函数不该认识 `Project`。

use ngy_daw::project::FadeCurve;
use ngy_daw::time::Frames;

use super::types::FadeEdge;

/// 没吸到任何目标时的长度网格：10 ms。比这更细的差别基本听不出来，倒是对不准位置。
pub(crate) const FADE_SNAP_SECONDS: f64 = 0.01;

/// 落点换算成淡化长度。
///
/// 淡入看落点离片段左边多远，淡出看离右边多远；落点在片段外时夹到端点，
/// 结果不会超过片段本身的长度。`grid` 为真时再对齐到 [`FADE_SNAP_SECONDS`]——
/// 只在没有吸到标记 / 片段边界这类目标时才用，吸到的位置不能被网格再挪走。
pub(crate) fn fade_frames_from(
    edge: FadeEdge,
    position: Frames,
    clip_start: Frames,
    clip_end: Frames,
    rate: u32,
    grid: bool,
) -> Frames {
    let length = clip_end.saturating_sub(clip_start);
    let position = position.clamp(clip_start, clip_end);
    let frames = match edge {
        FadeEdge::In => position - clip_start,
        FadeEdge::Out => clip_end - position,
    };
    if grid {
        snap_frames(frames.min(length), rate).min(length)
    } else {
        frames.min(length)
    }
}

/// 把帧数对齐到 [`FADE_SNAP_SECONDS`] 的整数倍。
pub(crate) fn snap_frames(frames: Frames, rate: u32) -> Frames {
    let step = (FADE_SNAP_SECONDS * rate as f64).round() as Frames;
    if step == 0 {
        return frames;
    }
    ((frames + step / 2) / step) * step
}

/// 淡化的遮罩多边形：`x` 是淡化区内的进度，`y` 是画布高度比例（0 在顶）。
///
/// 遮罩盖在**曲线之上**——增益越小盖得越多，增益为 1 的地方一点不盖。于是露出来的
/// 那条边就是曲线本身：直线淡入是一条斜线，等功率往外鼓，S 曲线两头更平。旧实现用
/// 一条线性渐变代替斜边，看起来和实际听到的衰减对不上。
///
/// 淡出是淡入的镜像：`x = 0`（淡出起点）满增益不盖，`x = 1`（片段末尾）盖满。
/// 纯函数，界面只把归一化坐标乘进尺寸；形状能直接单测。
pub(crate) fn fade_cover_polygon(
    curve: FadeCurve,
    edge: FadeEdge,
    steps: usize,
) -> Vec<(f32, f32)> {
    let steps = steps.max(1);
    // 淡出用的是同一条曲线的镜像：淡化区起点满增益，末端静音。
    let cover = |t: f32| match edge {
        FadeEdge::In => 1.0 - curve.gain(t),
        FadeEdge::Out => 1.0 - curve.gain(1.0 - t),
    };
    let mut points = Vec::with_capacity(steps + 3);
    // 左上角起笔，最后一段闭合边顺着顶边回到这里。
    points.push((0.0, 0.0));
    match edge {
        FadeEdge::In => {
            // 曲线点自带左边缘：t = 0 时增益 0，遮罩盖满整列。
            for index in 0..=steps {
                let t = index as f32 / steps as f32;
                points.push((t, cover(t)));
            }
        }
        FadeEdge::Out => {
            // 先把右上角补上：否则闭合边会从右下角直接斜切回左上角，盖出一个三角形。
            points.push((1.0, 0.0));
            // 倒着沿曲线走回左端，闭合边落在左边缘上。
            for index in (0..=steps).rev() {
                let t = index as f32 / steps as f32;
                points.push((t, cover(t)));
            }
        }
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// 2 秒的片段，从 1 秒处开始。
    fn clip() -> (Frames, Frames) {
        let start = RATE as Frames;
        (start, start + 2 * RATE as Frames)
    }

    #[test]
    fn fade_in_follows_the_left_edge() {
        let (start, end) = clip();
        let length = end - start;

        assert_eq!(
            fade_frames_from(FadeEdge::In, start, start, end, RATE, false),
            0
        );
        assert_eq!(
            fade_frames_from(FadeEdge::In, start + length / 2, start, end, RATE, false),
            length / 2,
            "落点在片段中间就是半个片段"
        );
        assert_eq!(
            fade_frames_from(FadeEdge::In, end, start, end, RATE, false),
            length
        );
    }

    #[test]
    fn fade_out_follows_the_right_edge() {
        let (start, end) = clip();
        let length = end - start;

        assert_eq!(
            fade_frames_from(FadeEdge::Out, end, start, end, RATE, false),
            0
        );
        assert_eq!(
            fade_frames_from(FadeEdge::Out, start, start, end, RATE, false),
            length
        );
    }

    #[test]
    fn drops_outside_the_clip_stay_at_the_ends() {
        let (start, end) = clip();
        let length = end - start;

        // 淡入拖到片段左边之外 → 没有淡入；拖到右边之外 → 整段淡入。
        assert_eq!(
            fade_frames_from(
                FadeEdge::In,
                start.saturating_sub(500),
                start,
                end,
                RATE,
                false
            ),
            0
        );
        assert_eq!(
            fade_frames_from(FadeEdge::In, end + 500, start, end, RATE, false),
            length
        );
        // 淡出反过来。
        assert_eq!(
            fade_frames_from(
                FadeEdge::Out,
                start.saturating_sub(500),
                start,
                end,
                RATE,
                false
            ),
            length
        );
        assert_eq!(
            fade_frames_from(FadeEdge::Out, end + 500, start, end, RATE, false),
            0
        );
    }

    #[test]
    fn degenerate_clips_do_not_panic() {
        // 还没探测出长度的片段：换算结果为 0。
        assert_eq!(fade_frames_from(FadeEdge::In, 100, 0, 0, RATE, false), 0);
        // 一帧长的片段配上很远的落点，也不该越界或 panic。
        assert_eq!(fade_frames_from(FadeEdge::In, 99_999, 0, 1, RATE, false), 1);
    }

    #[test]
    fn snap_rounds_to_the_nearest_grid_step() {
        let step = (FADE_SNAP_SECONDS * RATE as f64).round() as Frames;
        assert_eq!(step, 480, "10ms @48k 应该是 480 帧");

        assert_eq!(snap_frames(0, RATE), 0);
        // 不到半格向下取整，过半点向上进位。
        assert_eq!(snap_frames(step / 2 - 1, RATE), 0);
        assert_eq!(snap_frames(step / 2, RATE), step);
        assert_eq!(snap_frames(step - 1, RATE), step);
        assert_eq!(snap_frames(step * 3 + 10, RATE), step * 3);
    }

    #[test]
    fn grid_only_applies_when_nothing_snapped() {
        let (start, end) = clip();
        let step = (FADE_SNAP_SECONDS * RATE as f64).round() as Frames;

        // 没吸附时：长度落在 10 ms 网格上。
        let loose = fade_frames_from(FadeEdge::In, start + step * 3 + 37, start, end, RATE, true);
        assert_eq!(loose % step, 0, "没吸附的长度要对齐网格：{loose}");

        // 吸附时调用方传 `grid = false`，长度保持吸附点算出来的原值。
        let exact = fade_frames_from(FadeEdge::In, start + step * 3 + 37, start, end, RATE, false);
        assert_eq!(exact, step * 3 + 37, "吸到目标的长度不能被网格挪走");
    }

    /// 多边形在 `t` 处的遮罩高度。同一列上可能有「顶角」和「曲线点」两个 y，
    /// 取最大的那个：那就是遮罩的下边界（曲线点）。
    fn cover(polygon: &[(f32, f32)], steps: usize, t: f32) -> f32 {
        let x = (t * steps as f32).round() / steps as f32;
        polygon
            .iter()
            .filter(|(px, _)| (px - x).abs() < 1e-6)
            .map(|(_, py)| *py)
            .fold(f32::MIN, f32::max)
    }

    #[test]
    fn linear_fade_in_covers_from_full_to_none() {
        let steps = 16;
        let polygon = fade_cover_polygon(FadeCurve::Linear, FadeEdge::In, steps);

        assert!(
            (cover(&polygon, steps, 0.0) - 1.0).abs() < 1e-6,
            "起点静音该盖满"
        );
        assert!(
            (cover(&polygon, steps, 0.5) - 0.5).abs() < 1e-6,
            "中点盖一半"
        );
        assert!(cover(&polygon, steps, 1.0).abs() < 1e-6, "终点满增益不该盖");
        for (x, y) in &polygon {
            assert!(
                (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y),
                "越界点：{x},{y}"
            );
        }
    }

    #[test]
    fn fade_out_mirrors_fade_in() {
        let steps = 16;
        for curve in FadeCurve::ALL {
            let inside = fade_cover_polygon(curve, FadeEdge::In, steps);
            let outside = fade_cover_polygon(curve, FadeEdge::Out, steps);
            for index in 0..=steps {
                let t = index as f32 / steps as f32;
                let mirror = cover(&inside, steps, 1.0 - t);
                let actual = cover(&outside, steps, t);
                assert!(
                    (actual - mirror).abs() < 1e-6,
                    "{} 的淡出应当是淡入的镜像：t={t} 处 {actual} != {mirror}",
                    curve.label()
                );
            }
            assert!(cover(&outside, steps, 0.0).abs() < 1e-6, "淡出起点不盖");
            assert!(
                (cover(&outside, steps, 1.0) - 1.0).abs() < 1e-6,
                "淡出末尾盖满"
            );
        }
    }

    #[test]
    fn curved_fades_hide_differently_than_a_straight_edge() {
        let steps = 32;
        let linear = fade_cover_polygon(FadeCurve::Linear, FadeEdge::In, steps);
        let equal_power = fade_cover_polygon(FadeCurve::EqualPower, FadeEdge::In, steps);
        let s_curve = fade_cover_polygon(FadeCurve::SCurve, FadeEdge::In, steps);

        // 等功率中点约 -3 dB，盖得比直线少，也就是露出来的更多。
        let middle = cover(&equal_power, steps, 0.5);
        assert!(
            (middle - (1.0 - std::f32::consts::FRAC_1_SQRT_2)).abs() < 1e-3,
            "等功率中点遮罩高度不对：{middle}"
        );
        assert!(middle < cover(&linear, steps, 0.5), "等功率该比直线露得多");

        // S 曲线两头更平：前段盖得多、后段盖得少。
        assert!(cover(&s_curve, steps, 0.1) > cover(&linear, steps, 0.1));
        assert!(cover(&s_curve, steps, 0.9) < cover(&linear, steps, 0.9));
    }

    #[test]
    fn zero_steps_do_not_produce_nan() {
        for edge in [FadeEdge::In, FadeEdge::Out] {
            let polygon = fade_cover_polygon(FadeCurve::SCurve, edge, 0);
            assert!(polygon.len() >= 3, "至少要能围出一块面：{}", polygon.len());
            for (x, y) in &polygon {
                assert!(x.is_finite() && y.is_finite(), "有 NaN 坐标：{x},{y}");
            }
        }
    }
}
