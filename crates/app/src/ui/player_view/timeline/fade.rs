//! 把手落点（像素）→ 淡化长度（帧）的换算。
//!
//! 抽成纯函数，边界（片段外、零长度、极端缩放）才好测。

use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::types::FadeEdge;

/// 淡化吸附网格：10ms。比这更细的差别基本听不出来，倒是对不准位置。
pub(crate) const FADE_SNAP_SECONDS: f64 = 0.01;

/// 把轨道行上的落点 `x` 换算成淡化长度。
///
/// 淡入看鼠标到片段左边的距离，淡出看鼠标到右边的距离；落点在片段外时夹到端点，
/// 结果不会超过片段本身的长度。`snap` 为真时再对齐到 [`FADE_SNAP_SECONDS`]。
pub(crate) fn fade_frames_at(
    edge: FadeEdge,
    x: f32,
    clip_start: Frames,
    clip_end: Frames,
    zoom: f32,
    rate: u32,
    snap: bool,
) -> Frames {
    // 片段长度就是两端之差，不必再让调用方传一遍。
    let length = clip_end.saturating_sub(clip_start);
    let start_px = frames_to_seconds(clip_start, rate) as f32 * zoom;
    let end_px = frames_to_seconds(clip_end, rate) as f32 * zoom;
    // 极短的片段换算完可能只剩零点几像素，给个下限免得后面除出离谱的值。
    let span = (end_px - start_px).max(1.0);
    let px = match edge {
        FadeEdge::In => (x - start_px).clamp(0.0, span),
        FadeEdge::Out => (end_px - x).clamp(0.0, span),
    };
    // 四舍五入可能比片段多出一帧，夹回去。
    let frames = seconds_to_frames((px / zoom) as f64, rate).min(length);
    if snap {
        snap_frames(frames, rate).min(length)
    } else {
        frames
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
    const ZOOM: f32 = 24.0;

    /// 2 秒的片段，从 1 秒处开始。
    fn clip() -> (Frames, Frames) {
        let start = RATE as Frames;
        (start, start + 2 * RATE as Frames)
    }

    fn px_of(frame: Frames) -> f32 {
        frames_to_seconds(frame, RATE) as f32 * ZOOM
    }

    #[test]
    fn fade_in_follows_the_left_edge() {
        let (start, end) = clip();
        let length = end - start;

        assert_eq!(
            fade_frames_at(FadeEdge::In, px_of(start), start, end, ZOOM, RATE, false),
            0
        );

        // 中点应该是半个片段，允许一帧的四舍五入误差。
        let mid = (px_of(start) + px_of(end)) / 2.0;
        let half = fade_frames_at(FadeEdge::In, mid, start, end, ZOOM, RATE, false);
        assert!(
            (half as i64 - length as i64 / 2).abs() <= 1,
            "中点应为半个片段，实际 {half}"
        );

        assert_eq!(
            fade_frames_at(FadeEdge::In, px_of(end), start, end, ZOOM, RATE, false),
            length
        );
    }

    #[test]
    fn fade_out_follows_the_right_edge() {
        let (start, end) = clip();
        let length = end - start;

        assert_eq!(
            fade_frames_at(FadeEdge::Out, px_of(end), start, end, ZOOM, RATE, false),
            0
        );
        assert_eq!(
            fade_frames_at(FadeEdge::Out, px_of(start), start, end, ZOOM, RATE, false),
            length
        );
    }

    #[test]
    fn drops_outside_the_clip_stay_at_the_ends() {
        let (start, end) = clip();
        let length = end - start;
        let far_left = px_of(start) - 500.0;
        let far_right = px_of(end) + 500.0;

        // 淡入拖到片段左边之外 → 没有淡入；拖到右边之外 → 整段淡入。
        assert_eq!(
            fade_frames_at(FadeEdge::In, far_left, start, end, ZOOM, RATE, false),
            0
        );
        assert_eq!(
            fade_frames_at(FadeEdge::In, far_right, start, end, ZOOM, RATE, false),
            length
        );
        // 淡出反过来。
        assert_eq!(
            fade_frames_at(FadeEdge::Out, far_left, start, end, ZOOM, RATE, false),
            length
        );
        assert_eq!(
            fade_frames_at(FadeEdge::Out, far_right, start, end, ZOOM, RATE, false),
            0
        );
    }

    #[test]
    fn degenerate_clips_do_not_panic() {
        // 还没探测出长度的片段：换算结果为 0。
        assert_eq!(
            fade_frames_at(FadeEdge::In, 100.0, 0, 0, ZOOM, RATE, false),
            0
        );
        // 一帧长的片段配上很大的缩放，也不该越界或 panic。
        let one = 1;
        for zoom in [4.0, 24.0, 400.0] {
            let frames = fade_frames_at(FadeEdge::In, 9999.0, 0, one, zoom, RATE, false);
            assert!(frames <= one, "zoom {zoom} 时超出片段：{frames}");
        }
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
    fn snapped_drags_land_on_the_grid() {
        let (start, end) = clip();
        let step = (FADE_SNAP_SECONDS * RATE as f64).round() as Frames;

        for offset in [37.0, 111.0, 500.0] {
            let frames = fade_frames_at(
                FadeEdge::In,
                px_of(start) + offset,
                start,
                end,
                ZOOM,
                RATE,
                true,
            );
            assert_eq!(frames % step, 0, "偏移 {offset}px 没落在网格上：{frames}");
        }
    }
}
