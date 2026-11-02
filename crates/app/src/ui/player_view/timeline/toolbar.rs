//! 时间线工具条：播放、定位、工程存盘与缩放。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::time::frames_to_seconds;

use super::super::view::PlayerView;

impl PlayerView {
    pub(super) fn render_timeline_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let border = theme.border;

        let playing = self.daw.as_ref().is_some_and(|engine| engine.is_playing());
        let rate = self.project.sample_rate;
        let length = frames_to_seconds(self.project.length(), rate);

        h_flex()
            .h(px(52.0))
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                Button::new("daw-play")
                    .primary()
                    .label(if playing { "暂停" } else { "播放" })
                    .on_click(cx.listener(|this, _, _, cx| this.daw_toggle(cx))),
            )
            .child(
                Button::new("daw-rewind")
                    .ghost()
                    .label("回到开头")
                    .on_click(cx.listener(|this, _, _, cx| this.daw_rewind(cx))),
            )
            .child(
                Button::new("daw-follow")
                    .ghost()
                    .label("定位播放头")
                    .on_click(cx.listener(|this, _, _, cx| this.follow_playhead(cx))),
            )
            .child(
                Button::new("daw-add-track")
                    .ghost()
                    .label("添加轨道…")
                    .on_click(cx.listener(|this, _, window, cx| this.add_track_dialog(window, cx))),
            )
            .child(
                Button::new("daw-open-project")
                    .ghost()
                    .label("打开…")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_project_dialog(window, cx)),
                    ),
            )
            .child(
                Button::new("daw-save-project")
                    .ghost()
                    .label("保存…")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.save_project_dialog(window, cx)),
                    ),
            )
            .child(
                Button::new("daw-pan-left")
                    .small()
                    .compact()
                    .ghost()
                    .label("◀")
                    .on_click(cx.listener(|this, _, _, cx| this.pan_timeline(-0.5, cx))),
            )
            .child(
                Button::new("daw-pan-right")
                    .small()
                    .compact()
                    .ghost()
                    .label("▶")
                    .on_click(cx.listener(|this, _, _, cx| this.pan_timeline(0.5, cx))),
            )
            .child(
                Button::new("daw-zoom-out")
                    .ghost()
                    .label("－")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_timeline(1.0 / 1.4, cx))),
            )
            .child(
                Button::new("daw-zoom-in")
                    .ghost()
                    .label("＋")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_timeline(1.4, cx))),
            )
            .child(div().flex_1())
            .child(div().text_sm().text_color(muted_foreground).child(format!(
                "{} · {} 轨 · {:.1}s",
                self.project.name,
                self.project.tracks.len(),
                length
            )))
            .into_any_element()
    }
}
