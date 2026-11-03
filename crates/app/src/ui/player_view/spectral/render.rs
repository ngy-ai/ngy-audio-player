//! 频谱面板的布局：工具条、频谱画布、右侧参数、状态行。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::spectral::{PaintMode, RepairMode, SpectralConfig};

use super::{SpectralPanel, Tool, notice_text, value_of};

/// 右侧参数栏宽度。
const SIDEBAR: f32 = 236.0;
/// 「已修复」列表最多铺几行。多出来的折成一句「还有 N 处」，别把按钮顶出屏幕。
const EDIT_ROWS: usize = 4;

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

impl SpectralPanel {
    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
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

    fn render_canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (_, _, width, height) = self.bounds.get();
        if width > 2.0 && height > 2.0 {
            self.ensure_image(width as u32, height as u32);
        }

        let theme = cx.theme();
        let primary = theme.primary;
        let muted = theme.muted;
        let border = theme.border;
        let cell = self.bounds.clone();
        let view = self.view();
        let playhead = self.playhead(cx);
        let grid_ready = self.spectrogram.is_some();
        let message = if self.loading {
            format!("正在分析频谱… {}%", self.shown_progress)
        } else if let Some(error) = &self.error {
            error.clone()
        } else if !grid_ready {
            "没有可分析的音频".into()
        } else {
            String::new()
        };

        let mut area = div()
            .relative()
            .flex_1()
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .bg(muted.opacity(0.35))
            .child(
                canvas(
                    move |bounds, _, _| {
                        cell.set((
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                        ));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| this.press(event.position, cx)),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.drag(
                    event.position,
                    event.pressed_button == Some(MouseButton::Left),
                    cx,
                )
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.release(cx)),
            )
            .on_scroll_wheel(
                cx.listener(|this, event: &ScrollWheelEvent, _, cx| this.wheel(event, cx)),
            );

        if let Some(image) = self.image.clone() {
            area = area.child(
                img(image)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            );
        }

        // 正在拉的框：松手才会真的涂上去，拖动时先给个看得见的边。
        if let Some(drag) = self.rect_drag {
            let (x0, y0) = drag.from;
            let (x1, y1) = drag.to;
            area = area.child(
                div()
                    .absolute()
                    .left(px(x0.min(x1)))
                    .top(px(y0.min(y1)))
                    .w(px((x1 - x0).abs().max(1.0)))
                    .h(px((y1 - y0).abs().max(1.0)))
                    .border_1()
                    .border_color(primary)
                    .bg(primary.opacity(0.12)),
            );
        }

        // 频率刻度：对数轴上标几个整点，涂的时候好判断位置。
        for hz in [100.0f32, 1_000.0, 10_000.0] {
            if hz < view.min_hz || hz > view.max_hz {
                continue;
            }
            let y = view.y_of(hz);
            if y < 8.0 || y > view.height - 8.0 {
                continue;
            }
            area = area.child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .top(px(y - 8.0))
                    .text_xs()
                    .text_color(muted.opacity(0.9))
                    .child(if hz >= 1_000.0 {
                        format!("{:.0}k", hz / 1_000.0)
                    } else {
                        format!("{hz:.0}")
                    }),
            );
        }

        // 时间刻度：底边标几个整点。缩放之后没有刻度就不知道自己在看哪一段。
        let step = tick_step(view.span / 6.0);
        let mut tick = (view.start / step).ceil() * step;
        let mut guard = 0;
        while tick <= view.start + view.span && guard < 12 {
            let x = view.x_of(tick);
            if (0.0..=view.width).contains(&x) {
                area = area.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .bottom_0()
                        .w(px(1.0))
                        .h(px(6.0))
                        .bg(muted.opacity(0.6)),
                );
                // 最右边的标签会顶出画布，往回挪一点。
                let offset = if x > view.width - 46.0 {
                    x - 46.0
                } else {
                    x + 3.0
                };
                area = area.child(
                    div()
                        .absolute()
                        .left(px(offset))
                        .bottom(px(6.0))
                        .text_xs()
                        .text_color(muted)
                        .child(clock(tick)),
                );
            }
            tick += step;
            guard += 1;
        }

        if let Some(ratio) = playhead {
            area = area.child(
                div()
                    .absolute()
                    .left(px(ratio * view.width))
                    .top_0()
                    .w(px(1.0))
                    .h_full()
                    .bg(primary),
            );
        }

        if !message.is_empty() {
            area = area.child(
                v_flex()
                    .absolute()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().foreground)
                            .child(message),
                    )
                    .when(self.loading, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("整曲频谱在后台分析，长曲子要等几秒"),
                        )
                    }),
            );
        }

        area.border_r_1().border_color(border).into_any_element()
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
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
                            this.notice = Some(super::fresh_notice(item.hint()));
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

    fn render_status(&mut self, cx: &mut Context<Self>) -> AnyElement {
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

    /// 播放头在视口里的比例。没在放这首、或位置不在视口内就不画。
    fn playhead(&self, cx: &App) -> Option<f32> {
        let view = self.view.upgrade()?;
        let snapshot = view.read(cx).snapshot.clone()?;
        let playing = snapshot.track?;
        if playing.path != self.track.path || playing.window != self.track.window {
            return None;
        }
        let ratio = (snapshot.position - self.view_start) / self.view_span;
        (0.0..=1.0).contains(&ratio).then_some(ratio as f32)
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

/// 刻度间隔：挑一个「整数感」的步长，别出现 0.37 秒一格。
pub(super) fn tick_step(target: f64) -> f64 {
    const STEPS: [f64; 14] = [
        0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0,
    ];
    STEPS
        .into_iter()
        .find(|step| *step >= target)
        .unwrap_or(300.0)
}

/// 频率 → `83 Hz` / `1.24 kHz`。
pub(super) fn frequency(hz: f32) -> String {
    if hz >= 1_000.0 {
        format!("{:.2} kHz", hz / 1_000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

/// 秒 → `m:ss.s`。
pub(super) fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    let minutes = (seconds / 60.0).floor() as u64;
    format!("{minutes}:{:04.1}", seconds - minutes as f64 * 60.0)
}

/// 网格的实际分辨率：时间步长与频率间隔。
fn grid_hint(grid: &ngy_audio_engine::spectral::Grid) -> String {
    let rate = grid.rate.max(1) as f32;
    format!(
        "{:.0} ms / {:.0} Hz",
        grid.hop as f32 * 1000.0 / rate,
        rate / grid.fft as f32
    )
}
