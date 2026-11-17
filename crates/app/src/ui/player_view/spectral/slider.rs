//! 滑块的当前值。三个滑块共用一份读法，免得各写一遍 match。

use gpui_kit::component::slider::{SliderState, SliderValue};
use gpui_kit::*;

/// 滑块的当前值。
pub(in crate::ui::player_view) fn value_of(state: &Entity<SliderState>, cx: &App) -> f32 {
    match state.read(cx).value() {
        SliderValue::Single(value) => value,
        SliderValue::Range(start, _) => start,
    }
}
