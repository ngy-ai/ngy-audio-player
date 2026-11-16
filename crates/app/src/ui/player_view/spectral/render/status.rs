//! 底部状态行：视口范围、分辨率、修复处数、指针读数，以及缩放 / 跟随按钮。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::SpectralPanel;
use super::{clock, frequency};

impl SpectralPanel {
    pub(super) fn render_status(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let duration = self.duration();
        let start = self.view_start;
        let end = (self.view_start + self.view_span).min(duration);
        let frames = self.grid().map(|grid| grid.frames).unwrap_or(0);
        let bins = self.grid().map(|grid| grid.bins()).unwrap_or(0);
        let edits = self.edits.len();

        h_flex()
            .h(px(34.0))
            .px_3()
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(border)
            .text_xs()
            .text_color(muted)
            .child(div().child(format!(
                "{} – {} / {}",
                clock(start),
                clock(end),
                clock(duration)
            )))
            .child(div().child(format!("{frames} 帧 × {bins} 频段")))
            .when(edits > 0, |this| {
                this.child(div().child(format!("{edits} 处修复")))
            })
            .when_some(self.hover, |this, (seconds, hz)| {
                this.child(
                    div()
                        .text_color(theme.foreground.opacity(0.65))
                        .child(format!("{} · {}", clock(seconds), frequency(hz))),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("spectral-fit")
                    .ghost()
                    .small()
                    .label("全曲")
                    .on_click(cx.listener(|this, _, _, cx| this.fit(cx))),
            )
            .child(
                Button::new("spectral-zoom-out")
                    .ghost()
                    .small()
                    .label("－")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(2.0, cx))),
            )
            .child(
                Button::new("spectral-zoom-in")
                    .ghost()
                    .small()
                    .label("＋")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(0.5, cx))),
            )
            .child(
                Button::new("spectral-follow")
                    .ghost()
                    .small()
                    .label("跟随播放")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(view) = this.view.upgrade() {
                            let position = view
                                .read(cx)
                                .snapshot
                                .as_ref()
                                .map(|snapshot| snapshot.position)
                                .unwrap_or(0.0);
                            this.follow_playhead(position, cx);
                        }
                    })),
            )
            .into_any_element()
    }
}
