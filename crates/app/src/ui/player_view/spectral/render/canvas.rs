//! 频谱画布：位图、拉框预览、频率与时间刻度、播放头、遮挡提示。

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::SpectralPanel;
use super::{clock, tick_step};

impl SpectralPanel {
    pub(super) fn render_canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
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
