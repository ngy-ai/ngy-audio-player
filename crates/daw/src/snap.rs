//! 吸附：把拖动中的位置对齐到有意义的边界。
//!
//! 纯函数，不知道界面、不碰滚轮也不碰解码器。调用方把缩放换算成帧、把候选位置
//! 收集成切片传进来，单测就能覆盖每种目标，缩放改变时也不用改这里的逻辑。
//!
//! 优先级从高到低：标记 > 片段首尾 > 播放头 > 整秒 > 零交叉。
//! 高优先级的目标只要落在阈值内就赢，哪怕低优先级那个更近——用户打的点
//! 比「整秒网格」更值得信任。

use crate::time::{Frames, seconds_to_frames};

/// 吸附目标的种类。界面可以拿它画一条辅助线，或者显示「吸到了哪里」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapTarget {
    Marker,
    ClipEdge,
    Playhead,
    WholeSecond,
    ZeroCrossing,
}

impl SnapTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::Marker => "标记",
            Self::ClipEdge => "片段边界",
            Self::Playhead => "播放头",
            Self::WholeSecond => "整秒",
            Self::ZeroCrossing => "零交叉",
        }
    }
}

/// 一次吸附需要的全部信息。都是纯数据，不持有工程，也不做 IO。
#[derive(Clone, Copy, Debug)]
pub struct SnapContext<'a> {
    /// 关掉时原样返回，界面不用再写一个 if。
    pub enabled: bool,
    pub markers: &'a [Frames],
    /// 所有片段的起止。拖动中的那个片段应当先排除掉，否则它会吸住自己。
    pub clip_edges: &'a [Frames],
    pub playhead: Option<Frames>,
    /// 整秒网格的步长（帧）。给 0 表示不吸整秒。
    pub second_step: Frames,
    /// 已经加载了波形的那一段才有零交叉；没加载就给空切片，自动降级。
    pub zero_crossings: &'a [Frames],
    /// 触发距离（帧）。用 [`threshold_for`] 从屏幕像素换算，别写死帧数。
    pub threshold: Frames,
}

impl Default for SnapContext<'_> {
    fn default() -> Self {
        Self {
            enabled: true,
            markers: &[],
            clip_edges: &[],
            playhead: None,
            second_step: 0,
            zero_crossings: &[],
            threshold: 0,
        }
    }
}

/// 吸附结果。`target` 为 `None` 表示没吸到，`position` 就是原值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapResult {
    pub position: Frames,
    pub target: Option<SnapTarget>,
    /// 吸到的那个点的位置，界面画辅助线用。
    pub anchor: Option<Frames>,
}

impl SnapResult {
    fn untouched(position: Frames) -> Self {
        Self {
            position,
            target: None,
            anchor: None,
        }
    }

    fn to(position: Frames, target: SnapTarget) -> Self {
        Self {
            position,
            target: Some(target),
            anchor: Some(position),
        }
    }
}

/// 屏幕上留给吸附的像素。缩放再极端，手感也是这 8 像素。
pub const SNAP_PIXELS: f64 = 8.0;

/// 把「屏幕像素」换算成「工程帧」。缩放是像素 / 秒。
pub fn threshold_for(pixels: f64, zoom: f32, rate: u32) -> Frames {
    // 只挡住 0 与非法值：夹到 1 px/秒会让缩得很小的视图吸附距离变小，
    // 手感就跟缩放绑死了，验收里「10 倍 / 0.1 倍像素一致」也就过不去。
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        f64::from(zoom)
    } else {
        1.0
    };
    seconds_to_frames(pixels.max(0.0) / zoom, rate)
}

/// 把 `position` 吸附到最近的目标上；吸不到就原样返回。
pub fn snap(position: Frames, context: &SnapContext<'_>) -> SnapResult {
    if !context.enabled || context.threshold == 0 {
        return SnapResult::untouched(position);
    }
    let limit = context.threshold;

    // 顺序就是优先级：谁先命中谁说话，后面更近的目标不再考虑。
    if let Some(anchor) = nearest(position, context.markers, limit) {
        return SnapResult::to(anchor, SnapTarget::Marker);
    }
    if let Some(anchor) = nearest(position, context.clip_edges, limit) {
        return SnapResult::to(anchor, SnapTarget::ClipEdge);
    }
    if let Some(playhead) = context.playhead
        && playhead.abs_diff(position) <= limit
    {
        return SnapResult::to(playhead, SnapTarget::Playhead);
    }
    if let Some(grid) = whole_second(position, context.second_step)
        && grid.abs_diff(position) <= limit
    {
        return SnapResult::to(grid, SnapTarget::WholeSecond);
    }
    if let Some(anchor) = nearest(position, context.zero_crossings, limit) {
        return SnapResult::to(anchor, SnapTarget::ZeroCrossing);
    }
    SnapResult::untouched(position)
}

/// 阈值内最近的候选。距离相同取先出现的那个，结果稳定、好测。
fn nearest(position: Frames, candidates: &[Frames], limit: Frames) -> Option<Frames> {
    candidates
        .iter()
        .copied()
        .filter(|candidate| candidate.abs_diff(position) <= limit)
        .min_by_key(|candidate| candidate.abs_diff(position))
}

/// 最近的整秒。`step` 为 0 表示不吸网格。
fn whole_second(position: Frames, step: Frames) -> Option<Frames> {
    if step == 0 {
        return None;
    }
    Some((position + step / 2) / step * step)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const SECOND: Frames = RATE as u64;

    #[test]
    fn clip_edges_snap_exactly() {
        let edges = [SECOND * 3, SECOND * 5];
        let context = SnapContext {
            clip_edges: &edges,
            threshold: 1_000,
            ..Default::default()
        };

        // 误差 0：吸过去就是那个帧，不多不少。
        for offset in [1u64, 137, 999] {
            assert_eq!(
                snap(SECOND * 3 + offset, &context),
                SnapResult {
                    position: SECOND * 3,
                    target: Some(SnapTarget::ClipEdge),
                    anchor: Some(SECOND * 3),
                }
            );
            assert_eq!(snap(SECOND * 5 - offset, &context).position, SECOND * 5);
        }
    }

    #[test]
    fn markers_win_over_closer_clip_edges() {
        let markers = [SECOND];
        let edges = [SECOND + 400];
        let context = SnapContext {
            markers: &markers,
            clip_edges: &edges,
            threshold: 1_000,
            ..Default::default()
        };

        // 片段边界更近，但标记优先级更高。
        let result = snap(SECOND + 390, &context);
        assert_eq!(result.position, SECOND);
        assert_eq!(result.target, Some(SnapTarget::Marker));
    }

    #[test]
    fn the_playhead_is_snapped_to_after_clip_edges() {
        let context = SnapContext {
            playhead: Some(SECOND * 2),
            threshold: 500,
            ..Default::default()
        };
        let result = snap(SECOND * 2 + 200, &context);
        assert_eq!(result.position, SECOND * 2);
        assert_eq!(result.target, Some(SnapTarget::Playhead));
    }

    #[test]
    fn whole_seconds_are_a_floor_target() {
        let context = SnapContext {
            second_step: SECOND,
            threshold: 200,
            ..Default::default()
        };
        // 3.002 秒 → 3.000 秒。
        let result = snap(SECOND * 3 + 96, &context);
        assert_eq!(result.position, SECOND * 3);
        assert_eq!(result.target, Some(SnapTarget::WholeSecond));
        // 阈值放到一整秒：正好在中间就往后吸，不在半路上抖。
        let wide = SnapContext {
            threshold: SECOND,
            ..context
        };
        assert_eq!(snap(SECOND * 3 + SECOND / 2, &wide).position, SECOND * 4);
    }

    #[test]
    fn zero_crossings_are_the_last_resort() {
        let crossings = [SECOND * 2 + 20_030];
        let context = SnapContext {
            second_step: SECOND,
            zero_crossings: &crossings,
            threshold: 100,
            ..Default::default()
        };
        // 最近的整秒在两万帧外，够不着；零交叉在阈值内，于是吸过去。
        let result = snap(SECOND * 2 + 20_040, &context);
        assert_eq!(result.position, SECOND * 2 + 20_030);
        assert_eq!(result.target, Some(SnapTarget::ZeroCrossing));
    }

    #[test]
    fn nothing_within_the_threshold_stays_put() {
        let edges = [SECOND];
        let context = SnapContext {
            clip_edges: &edges,
            threshold: 100,
            ..Default::default()
        };
        assert_eq!(
            snap(SECOND + 500, &context),
            SnapResult::untouched(SECOND + 500)
        );
    }

    #[test]
    fn disabled_snapping_returns_the_input_verbatim() {
        let markers = [SECOND];
        let context = SnapContext {
            enabled: false,
            markers: &markers,
            threshold: SECOND,
            ..Default::default()
        };
        for position in [SECOND - 1, SECOND, SECOND + 1, 12_345] {
            assert_eq!(snap(position, &context), SnapResult::untouched(position));
        }
    }

    #[test]
    fn the_trigger_distance_is_constant_in_pixels() {
        // 缩放 10 倍、0.1 倍时，8 像素对应的帧数不同，但换算回像素必须还是 8。
        for zoom in [0.1f32, 1.0, 10.0, 240.0] {
            let limit = threshold_for(SNAP_PIXELS, zoom, RATE);
            let pixels = crate::time::frames_to_seconds(limit, RATE) * f64::from(zoom);
            assert!(
                (pixels - SNAP_PIXELS).abs() < 0.5,
                "缩放 {zoom} 时阈值折回屏幕是 {pixels} 像素"
            );
        }
    }

    #[test]
    fn empty_contexts_never_snap() {
        let context = SnapContext {
            threshold: SECOND,
            ..Default::default()
        };
        assert_eq!(snap(SECOND + 7, &context).target, None);
    }
}
