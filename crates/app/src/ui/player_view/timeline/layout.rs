//! 时间线外壳：工具条、一次性提示，以及「轨道头 + 画布」两列布局。

use std::time::Duration;

use gpui_kit::component::*;
use gpui_kit::*;

use super::super::view::PlayerView;

impl PlayerView {
    pub(crate) fn render_timeline(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let background = theme.background;
        let border = theme.border;
        let muted_foreground = theme.muted_foreground;

        let mut root = v_flex()
            .flex_1()
            .min_h_0()
            .bg(background)
            .child(self.render_timeline_toolbar(cx));

        // 提示只留几秒：存盘结果不需要一直挂在界面上。
        if let Some((text, at)) = &self.daw_notice
            && at.elapsed() < Duration::from_secs(6)
        {
            root = root.child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child(text.clone()),
            );
        }

        // 纵向滚动放在最外层，左右两列是它的子元素：滚一次两边一起动，
        // 不需要拿两个句柄去手动对齐。横向滚动仍然只在右列内部。
        root = root.child(
            div()
                .id("daw-timeline-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.timeline_vscroll)
                .border_t_1()
                .border_color(border)
                .child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .child(self.render_track_heads(cx))
                        .child(self.render_timeline_canvas(cx)),
                ),
        );

        // 混音器独立成一块：时间线本体（轨道头 + 画布）的布局一点不动，
        // 面板只是根节点下多出来的一行固定高度，收起时连这一行都没有。
        if self.mixer_open {
            root = root.child(self.render_mixer(cx));
        }

        root.into_any_element()
    }
}
