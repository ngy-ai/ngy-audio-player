//! 淡化把手：夹在片段上沿的小方块，能拖（改长度）、能滚（一格一步微调）。
//! 淡入淡出各建一个，只有锚点与 id 不同。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::ScrollWheelEvent;
use gpui_kit::*;

use super::super::super::view::PlayerView;
use super::super::types::{FadeDrag, FadeEdge};
use super::label::scroll_steps;

/// 把手元素。`left` 是它在片段内的横坐标，`clip_left` 是片段在轨道行里的横坐标
/// ——拖拽预览拿到的 `position` 相对片段，加片段左边才是行坐标。
pub(super) fn fade_handle(
    id: String,
    edge: FadeEdge,
    left: f32,
    clip_id: u64,
    clip_left: f32,
    color: Hsla,
    view: WeakEntity<PlayerView>,
) -> AnyElement {
    div()
        .id(id)
        .absolute()
        .left(px(left))
        .top(px(0.0))
        .w(px(12.0))
        .h(px(16.0))
        .rounded_md()
        .bg(color)
        .cursor_pointer()
        .on_drag(
            FadeDrag {
                clip_id,
                edge,
                start_x: Rc::new(Cell::new(None)),
                fine: Rc::new(Cell::new(false)),
            },
            move |drag, position, _, cx| {
                // position 是相对父元素（片段）的偏移，加上片段左边才是轨道行坐标。
                drag.start_x.set(Some(clip_left + f32::from(position.x)));
                cx.new(|_| drag.clone())
            },
        )
        .on_scroll_wheel(move |event: &ScrollWheelEvent, _, cx| {
            let steps = scroll_steps(event);
            if steps != 0 {
                // 别让外层画布跟着滚，滚轮在这里只调长度。
                cx.stop_propagation();
                view.update(cx, |this, cx| this.nudge_fade(clip_id, edge, steps, cx))
                    .ok();
            }
        })
        .into_any_element()
}
