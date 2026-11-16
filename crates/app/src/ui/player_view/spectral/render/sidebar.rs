//! 右侧参数栏：工具、笔刷、处理方式、已修复列表、底部动作按钮。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::spectral::{PaintMode, RepairMode};

use super::super::{SpectralPanel, Tool, fresh_notice, value_of};
use super::labels::clock;

/// 右侧参数栏宽度。
const SIDEBAR: f32 = 236.0;
/// 「已修复」列表最多铺几行。多出来的折成一句「还有 N 处」，别把按钮顶出屏幕。
const EDIT_ROWS: usize = 4;

impl SpectralPanel {
    pub(super) fn render_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let paint = self.paint;
        let tool = self.tool;
        let mode = self.mode;
        let working = self.working;
        let has_edits = !self.edits.is_empty();
        let has_mask = !self.mask.is_empty();
        let has_history = !self.history.is_empty();
        let has_redo = !self.redo.is_empty();
        let rate = self.edits.rate() as f64;

        v_flex()
            .w(px(SIDEBAR))
            .h_full()
            .flex_none()
            .gap_2()
            .p_3()
            .border_l_1()
            .border_color(border)
            .child(section("工具", muted))
            .child(h_flex().gap_2().children(Tool::ALL.into_iter().map(|item| {
                let selected = item == tool;
                Button::new(format!("spectral-tool-{}", item.label()))
                    .small()
                    .label(item.label())
                    .when(selected, |button| button.primary())
                    .when(!selected, |button| button.outline())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tool(item, cx)))
            })))
            .when(tool != Tool::Brush, |this| {
                this.child(div().text_xs().text_color(muted).child(tool.hint()))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("spectral-paint")
                            .small()
                            .label("涂抹")
                            .when(paint == PaintMode::Paint, |button| button.primary())
                            .when(paint != PaintMode::Paint, |button| button.outline())
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_paint(PaintMode::Paint, cx)),
                            ),
                    )
                    .child(
                        Button::new("spectral-erase")
                            .small()
                            .label("擦除")
                            .when(paint == PaintMode::Erase, |button| button.primary())
                            .when(paint != PaintMode::Erase, |button| button.outline())
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_paint(PaintMode::Erase, cx)),
                            ),
                    ),
            )
            .child(slider_row("大小", &self.brush.size, "px", cx, muted))
            .child(slider_row("羽化", &self.brush.feather, "", cx, muted))
            .child(slider_row("力度", &self.brush.strength, "", cx, muted))
            .child(section("处理方式", muted))
            .children(RepairMode::ALL.into_iter().map(|item| {
                let selected = item == mode;
                Button::new(format!("spectral-mode-{}", item.label()))
                    .small()
                    .w_full()
                    .label(item.label())
                    .when(selected, |button| button.primary())
                    .when(!selected, |button| button.outline())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if item == RepairMode::Attenuate {
                            this.notice = Some(fresh_notice(item.hint()));
                        }
                        this.set_mode(item, cx)
                    }))
            }))
            .child(div().text_xs().text_color(muted).child(self.mode.hint()))
            .when(self.mode != RepairMode::Reconstruct, |this| {
                this.child(slider_row("衰减", &self.attenuation, "dB", cx, muted))
            })
            .when(has_edits, |this| {
                this.child(section("已修复", muted))
                    .children(self.edits.edits().iter().take(EDIT_ROWS).map(|edit| {
                        let label = format!(
                            "{} – {}",
                            clock(edit.start as f64 / rate),
                            clock(edit.end() as f64 / rate)
                        );
                        let order = edit.order;
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().text_xs().text_color(muted).child(label))
                            .child(div().flex_1())
                            .child(
                                Button::new(format!("spectral-drop-{order}"))
                                    .ghost()
                                    .small()
                                    .label("✕")
                                    .disabled(working)
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.drop_edit(order, cx)
                                        }),
                                    ),
                            )
                    }))
                    .when(self.edits.len() > EDIT_ROWS, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("还有 {} 处…", self.edits.len() - EDIT_ROWS)),
                        )
                    })
            })
            .child(div().flex_1())
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("spectral-apply")
                            .small()
                            .flex_1()
                            .label(if working {
                                "处理中…".to_string()
                            } else {
                                "应用修复".to_string()
                            })
                            .disabled(working || !has_mask)
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    )
                    .child(
                        Button::new("spectral-undo")
                            .ghost()
                            .small()
                            .label("撤销")
                            .disabled(working || !has_history)
                            .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                    )
                    .child(
                        Button::new("spectral-redo")
                            .ghost()
                            .small()
                            .label("重做")
                            .disabled(working || !has_redo)
                            .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("spectral-audition")
                            .ghost()
                            .small()
                            .label("对比")
                            .disabled(working || !has_mask)
                            .on_click(cx.listener(|this, _, window, cx| this.audition(window, cx))),
                    )
                    .child(
                        Button::new("spectral-preview")
                            .ghost()
                            .small()
                            .label("整轨试听")
                            .disabled(working || !has_edits)
                            .on_click(cx.listener(|this, _, window, cx| this.preview(window, cx))),
                    )
                    .child(
                        Button::new("spectral-export")
                            .ghost()
                            .small()
                            .label("导出…")
                            .disabled(working || !has_edits)
                            .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
                    ),
            )
            .child(
                h_flex().gap_2().child(div().flex_1()).child(
                    Button::new("spectral-clear")
                        .ghost()
                        .small()
                        .label("清空涂鸦")
                        .disabled(!has_mask)
                        .on_click(cx.listener(|this, _, _, cx| this.clear_mask(cx))),
                ),
            )
            .into_any_element()
    }
}

fn section(title: &'static str, muted: Hsla) -> AnyElement {
    div()
        .pt_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(title)
        .into_any_element()
}

fn slider_row(
    label: &'static str,
    state: &Entity<SliderState>,
    unit: &'static str,
    cx: &App,
    muted: Hsla,
) -> AnyElement {
    let value = value_of(state, cx);
    let text = if unit.is_empty() {
        format!("{value:.2}")
    } else {
        format!("{value:.1} {unit}")
    };
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().text_xs().text_color(muted).child(label))
                .child(div().flex_1())
                .child(div().text_xs().child(text)),
        )
        .child(Slider::new(state))
        .into_any_element()
}
