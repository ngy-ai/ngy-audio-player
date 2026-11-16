//! 频谱面板的布局：工具条、频谱画布、右侧参数、状态行。
//!
//! 四个区域各占一个子模块，改哪块看哪个文件；`labels` 放刻度与读数的格式化
//! 函数——它们被多个区域共用，单测也直接引。

use gpui_kit::component::*;
use gpui_kit::*;

use super::SpectralPanel;

mod canvas;
mod labels;
mod sidebar;
mod status;
mod toolbar;

pub(super) use labels::{clock, frequency, tick_step};

impl Render for SpectralPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        v_flex()
            .size_full()
            .bg(background)
            .child(self.render_toolbar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_canvas(cx))
                    .child(self.render_sidebar(cx)),
            )
            .child(self.render_status(cx))
    }
}
