//! 吸附后的落点（工程帧）→ 淡化长度的换算。
//!
//! 抽成纯函数，边界（片段外、零长度、极端缩放）才好测。像素 → 帧这一步在视图里做：
//! 吸附要用整份工程的上下文，纯函数不该认识 `Project`。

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
}
