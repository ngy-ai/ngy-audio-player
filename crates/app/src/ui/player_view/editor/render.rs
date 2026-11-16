//! 面板布局：标题、波形、五个滑块、归一化开关、格式选择与底部按钮。

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::export::ExportFormat;

use super::super::settings::write_setting;
use super::panel::{EditorPanel, value_of};

impl Render for EditorPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let duration = self.duration();

        let waveform = self.render_waveform(cx);

        let controls = v_flex()
            .gap_1()
            .child(self.value_row("起点", &self.start, "s", cx, muted))
            .child(self.value_row("终点", &self.end, "s", cx, muted))
            .child(self.value_row("增益", &self.gain, "dB", cx, muted))
            .child(self.value_row("淡入", &self.fade_in, "s", cx, muted))
            .child(self.value_row("淡出", &self.fade_out, "s", cx, muted));

        let normalize = self.normalize;
        let exporting = self.exporting;
        let format = self.format;
        let ffmpeg_missing = ExportFormat::ALL
            .iter()
            .any(|item| item.encoder().is_some() && !item.available());
        let notice = self.notice.as_ref().map(|(text, _)| text.clone());

        v_flex()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.track.display_title()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("时长 {duration:.2} s")),
                    ),
            )
            .child(waveform)
            .child(controls)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("峰值归一化到 -1 dBFS"))
                    .child(Switch::new("editor-normalize").checked(normalize).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.normalize = !normalize;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child("导出格式"))
                    .children(ExportFormat::ALL.into_iter().map(|item| {
                        chip(
                            format!("editor-format-{}", item.extension()),
                            item.label(),
                            item == format,
                            item.available() && !exporting,
                        )
                        .when(item == format, |button| {
                            button.with_variant(ButtonVariant::Primary)
                        })
                        .when(item != format, |button| button.outline())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.format = item;
                            write_setting("export.format", item.extension());
                            cx.notify();
                        }))
                    }))
                    .children(ffmpeg_missing.then(|| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("非 WAV 需要系统 ffmpeg")
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .pt_2()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Button::new("editor-export")
                            .primary()
                            .label(if exporting {
                                "导出中…".to_string()
                            } else {
                                format!("导出选区 {}…", format.label())
                            })
                            .disabled(exporting)
                            .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
                    )
                    .child(
                        Button::new("editor-export-all")
                            .ghost()
                            .label("批量导出列表…")
                            .disabled(exporting)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export_all(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("editor-all")
                            .ghost()
                            .label("全选")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let duration = this.duration();
                                this.start.update(cx, |state, cx| {
                                    state.set_value(0.0, window, cx);
                                });
                                this.end.update(cx, |state, cx| {
                                    state.set_value(duration, window, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .children(notice.map(|text| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .max_w(px(280.0))
                            .child(text)
                    })),
            )
    }
}

impl EditorPanel {
    fn value_row(
        &self,
        label: &'static str,
        state: &Entity<SliderState>,
        unit: &'static str,
        cx: &App,
        muted: impl Into<Hsla>,
    ) -> AnyElement {
        let value = value_of(state, cx);
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .w(px(64.0))
                    .text_xs()
                    .text_color(muted.into())
                    .child(label),
            )
            .child(div().flex_1().child(Slider::new(state)))
            .child(
                div()
                    .w(px(64.0))
                    .text_xs()
                    .text_right()
                    .child(format!("{value:.2} {unit}")),
            )
            .into_any_element()
    }
}

/// 格式小按钮：和格式转换面板的样式保持一致。
fn chip(id: String, label: &'static str, selected: bool, enabled: bool) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .when(selected, |button| {
            button.with_variant(ButtonVariant::Primary)
        })
        .disabled(!enabled)
}
