//! 把手落点（像素）→ 淡化长度（帧）的换算。
//!
//! 抽成纯函数，边界（片段外、零长度、极端缩放）才好测。

use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::types::FadeEdge;

/// 把轨道行上的落点 `x` 换算成淡化长度。
///
/// 淡入看鼠标到片段左边的距离，淡出看鼠标到右边的距离；落点在片段外时夹到端点，
/// 结果不会超过片段本身的长度。
pub(crate) fn fade_frames_at(
    edge: FadeEdge,
    x: f32,
    clip_start: Frames,
    clip_end: Frames,
    zoom: f32,
    rate: u32,
    length: Frames,
) -> Frames {
    let start_px = frames_to_seconds(clip_start, rate) as f32 * zoom;
    let end_px = frames_to_seconds(clip_end, rate) as f32 * zoom;
    // 极短的片段换算完可能只剩零点几像素，给个下限免得后面除出离谱的值。
    let span = (end_px - start_px).max(1.0);
    let px = match edge {
        FadeEdge::In => (x - start_px).clamp(0.0, span),
        FadeEdge::Out => (end_px - x).clamp(0.0, span),
    };
    // 四舍五入可能比片段多出一帧，夹回去。
    seconds_to_frames((px / zoom) as f64, rate).min(length)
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
            fade_frames_at(FadeEdge::In, px_of(start), start, end, ZOOM, RATE, length),
            0
        );

        // 中点应该是半个片段，允许一帧的四舍五入误差。
        let mid = (px_of(start) + px_of(end)) / 2.0;
        let half = fade_frames_at(FadeEdge::In, mid, start, end, ZOOM, RATE, length);
        assert!(
            (half as i64 - length as i64 / 2).abs() <= 1,
            "中点应为半个片段，实际 {half}"
        );

        assert_eq!(
            fade_frames_at(FadeEdge::In, px_of(end), start, end, ZOOM, RATE, length),
            length
        );
    }

    #[test]
    fn fade_out_follows_the_right_edge() {
        let (start, end) = clip();
        let length = end - start;

        assert_eq!(
            fade_frames_at(FadeEdge::Out, px_of(end), start, end, ZOOM, RATE, length),
            0
        );
        assert_eq!(
            fade_frames_at(FadeEdge::Out, px_of(start), start, end, ZOOM, RATE, length),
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
            fade_frames_at(FadeEdge::In, far_left, start, end, ZOOM, RATE, length),
            0
        );
        assert_eq!(
            fade_frames_at(FadeEdge::In, far_right, start, end, ZOOM, RATE, length),
            length
        );
        // 淡出反过来。
        assert_eq!(
            fade_frames_at(FadeEdge::Out, far_left, start, end, ZOOM, RATE, length),
            length
        );
        assert_eq!(
            fade_frames_at(FadeEdge::Out, far_right, start, end, ZOOM, RATE, length),
            0
        );
    }

    #[test]
    fn degenerate_clips_do_not_panic() {
        // 还没探测出长度的片段：换算结果为 0。
        assert_eq!(fade_frames_at(FadeEdge::In, 100.0, 0, 0, ZOOM, RATE, 0), 0);
        // 一帧长的片段配上很大的缩放，也不该越界或 panic。
        let one = 1;
        for zoom in [4.0, 24.0, 400.0] {
            let frames = fade_frames_at(FadeEdge::In, 9999.0, 0, one, zoom, RATE, one);
            assert!(frames <= one, "zoom {zoom} 时超出片段：{frames}");
        }
    }
}
