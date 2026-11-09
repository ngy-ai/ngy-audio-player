//! 时间线的固定尺寸。改这些要同时看轨道头、轨道行和标尺，否则第一行就错位。

use ngy_daw::time::{Frames, seconds_to_frames};

/// 时间线每秒占多少像素。
pub(crate) const DEFAULT_ZOOM: f32 = 24.0;
/// 左侧轨道头宽度。要放下两个推子和数值，比只有名字时宽一些。
pub(super) const TRACK_HEAD_WIDTH: f32 = 210.0;
/// 一行轨道的高度：名字 + 增益滑块 + 声像滑块。
pub(super) const TRACK_HEIGHT: f32 = 84.0;
/// 标尺高度。轨道头第一行要跟它对齐。
pub(super) const RULER_HEIGHT: f32 = 26.0;
/// 标尺下方的标记带高度。两列各插一行同高元素，靠同序号对齐。
pub(crate) const MARKER_HEIGHT: f32 = 24.0;
/// 每个刻度之间至少留这么多像素，免得标签挤成一团。
pub(super) const MIN_TICK_GAP: f32 = 64.0;

/// 轨道行 / 标尺上的像素 → 工程帧。
///
/// 缩放非法时按 1 px/秒 处理：与 `ngy_daw::snap::threshold_for` 的约定一致，
/// 别让「换算位置」与「换算吸附阈值」对坏缩放给出两套结果。
pub(crate) fn frames_at_pixels(x: f32, zoom: f32, rate: u32) -> Frames {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    seconds_to_frames((x.max(0.0) / zoom) as f64, rate)
}
