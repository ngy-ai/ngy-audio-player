//! 顶部工具条：分析精度、网格分辨率提示、一次性提示、关闭。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::spectral::{Grid, SpectralConfig};

use super::super::{SpectralPanel, notice_text};

impl SpectralPanel {
    pub(super) fn render_toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let config = self.config;
        let title = self.track.display_title();
        let notice = notice_text(self);

        h_flex()
            .h(px(50.0))
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("频谱修复"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .max_w(px(220.0))
                    .overflow_hidden()
                    .child(title),
            )
            .child(div().w(px(1.0)).h(px(18.0)).bg(border))
            .child(div().text_xs().text_color(muted).child("分析精度"))
            .children(SpectralConfig::ALL.into_iter().map(|item| {
                let selected = item == config;
                Button::new(format!("spectral-config-{}", item.fft))
                    .small()
                    .label(item.label())
                    .when(selected, |button| button.primary())
                    .when(!selected, |button| button.outline())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_config(item, cx)))
            }))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(self.grid().map(grid_hint).unwrap_or_default()),
            )
            .child(div().flex_1())
            .children(notice.map(|text| {
                div()
                    .text_xs()
                    .text_color(muted)
                    .max_w(px(360.0))
                    .child(text)
            }))
            .child(
                Button::new("spectral-close")
                    .ghost()
                    .small()
                    .label("关闭")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(view) = this.view.upgrade() {
                            view.update(cx, |view, cx| view.close_spectral(cx));
                        }
                    })),
            )
            .into_any_element()
    }
}

/// 网格的实际分辨率：时间步长与频率间隔。
fn grid_hint(grid: &Grid) -> String {
    let rate = grid.rate.max(1) as f32;
    format!(
        "{:.0} ms / {:.0} Hz",
        grid.hop as f32 * 1000.0 / rate,
        rate / grid.fft as f32
    )
}
