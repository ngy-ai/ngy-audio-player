//! 右侧画布：标尺、轨道行与播放头，一起横向滚动。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::time::frames_to_seconds;

use super::super::view::PlayerView;
use super::metrics::{MIN_TICK_GAP, RULER_HEIGHT};
use super::types::RangeDrag;

impl PlayerView {
    pub(super) fn render_timeline_canvas(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let primary = theme.primary;
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;

        let zoom = self.timeline_zoom;
        let rate = self.project.sample_rate;
        let seconds = frames_to_seconds(self.project.length(), rate);
        // 至少留 20 秒的画布：空工程也要能看见刻度和播放头。
        let content_seconds = seconds.max(20.0) + 4.0;
        let width = content_seconds as f32 * zoom;

        let playhead = self
            .daw
            .as_ref()
            .map(|engine| engine.position_seconds())
            .unwrap_or(0.0);

        // `flex_none` 不能省：外层是横向滚动容器，画布作为 flex 子项会被压回视口宽，
        // 滚动范围就只剩一屏，时间线后半段拖不过去。
        let mut canvas = v_flex()
            .id("daw-canvas-content")
            .w(px(width))
            .flex_none()
            .relative()
            // 从标尺拖出来时才知道选区：拖到哪儿就把选区改到哪儿，
            // 松手时停在最后那个位置上，不需要额外的落点事件。
            .on_drag_move::<RangeDrag>({
                let view = cx.entity().downgrade();
                move |event, _, cx| {
                    let current: f32 = (event.event.position.x - event.bounds.origin.x).into();
                    let Some(anchor) = event.drag(cx).anchor.get() else {
                        return;
                    };
                    view.update(cx, |this, cx| this.set_export_range(anchor, current, cx))
                        .ok();
                }
            });

        // —— 标尺 ——
        let mut ruler = div()
            .id("daw-ruler")
            .h(px(RULER_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.2))
            .cursor_pointer()
            .on_drag(
                RangeDrag {
                    anchor: Rc::new(Cell::new(None)),
                },
                |drag, position, _, cx| {
                    // `position` 相对画布：画布左边缘就是 0 秒，不用再减偏移。
                    drag.anchor.set(Some(f32::from(position.x)));
                    cx.new(|_| drag.clone())
                },
            );
        let step = tick_step(zoom);
        let mut tick = 0.0f64;
        // 上限只是防呆：极端缩放时别生成几万个元素。
        for _ in 0..400 {
            if tick as f32 * zoom > width {
                break;
            }
            let left = tick as f32 * zoom;
            ruler = ruler.child(
                v_flex()
                    .absolute()
                    .left(px(left))
                    .top(px(0.0))
                    .h_full()
                    .child(div().w(px(1.0)).h(px(7.0)).bg(border))
                    .child(
                        div()
                            .pl(px(4.0))
                            .pb(px(2.0))
                            .text_xs()
                            .text_color(muted_foreground)
                            .child(time_label(tick)),
                    ),
            );
            tick += step;
        }
        canvas = canvas.child(ruler);

        // —— 轨道行 ——
        for track in &self.project.tracks {
            canvas = canvas.child(self.render_track_row(track, rate, zoom, cx));
        }

        // —— 导出选区 ——
        if let Some((start, end)) = self.export_range {
            let left = frames_to_seconds(start, rate) as f32 * zoom;
            let width = (frames_to_seconds(end.saturating_sub(start), rate) as f32 * zoom).max(1.0);
            canvas = canvas.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .w(px(width))
                    .bg(primary.opacity(0.1))
                    .border_l_1()
                    .border_r_1()
                    .border_color(primary.opacity(0.6)),
            );
        }

        // —— 播放头 ——
        canvas = canvas.child(
            div()
                .absolute()
                .left(px(playhead as f32 * zoom))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(px(1.5))
                .bg(primary),
        );

        div()
            .id("daw-timeline-canvas")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.timeline_scroll)
            .child(canvas)
            .into_any_element()
    }
}

/// 当前缩放下一格刻度代表多少秒。
pub(super) fn tick_step(zoom: f32) -> f64 {
    const CANDIDATES: [f64; 12] = [
        0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
    ];
    CANDIDATES
        .into_iter()
        .find(|step| *step as f32 * zoom >= MIN_TICK_GAP)
        .unwrap_or(600.0)
}

pub(super) fn time_label(seconds: f64) -> String {
    let total = seconds.round() as u64;
    if total < 60 {
        format!("{total}s")
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}
