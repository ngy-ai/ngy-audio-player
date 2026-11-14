//! 右侧画布：标尺、轨道行与播放头，一起横向滚动。

use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::MASTER_OWNER;
use ngy_daw::time::frames_to_seconds;

use super::super::automation::AutoPointDrag;
use super::super::timeline_markers::MarkerDrag;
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
            // 拖动中只改界面选区；循环开启时，松手才一次性重配混音线程。
            .on_drag_move::<RangeDrag>({
                let view = cx.entity().downgrade();
                move |event, _, cx| {
                    // 按下点和当前位置都在窗口坐标系里，减掉画布左边缘才是画布内像素。
                    let canvas_left: f32 = event.bounds.origin.x.into();
                    let current: f32 = event.event.position.x.into();
                    let fine = event.event.modifiers.shift;
                    view.update(cx, |this, cx| {
                        this.drag_export_range(canvas_left, current, fine, cx)
                    })
                    .ok();
                }
            })
            .on_drop(cx.listener(|this, _: &RangeDrag, _, cx| {
                this.apply_selection_loop(cx);
            }))
            // 点被拖出子轨道高度时，落点落在外壳上：兜底收一次，`applied`
            // 保证和子轨道自己的 `on_drop` 不会改两次工程。
            .on_drop(cx.listener(|this, drag: &AutoPointDrag, _, cx| {
                this.apply_automation_drop(drag, cx);
            }))
            // 标记脱手：窗口横坐标存进载荷，落点换算交给 `apply_marker_drop`。
            .on_drag_move::<MarkerDrag>(move |event, _, cx| {
                let drag = event.drag(cx);
                drag.at.set(Some(f32::from(event.event.position.x)));
                drag.fine.set(event.event.modifiers.shift);
            })
            .on_drop(cx.listener(|this, drag: &MarkerDrag, _, cx| {
                this.apply_marker_drop(drag, cx);
            }));

        // —— 标尺 ——
        let mut ruler = div()
            .id("daw-ruler")
            // 拖拽测试要拿到标尺的坐标，挂个可观测的身份。
            .test_support()
            .h(px(RULER_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.2))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    // 起点只能在这里记：拖拽越过阈值才触发，那时已经离开按下点几十像素。
                    this.range_anchor = Some(f32::from(event.position.x));
                    cx.notify();
                }),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                // click 是窗口坐标；换算时加回横向滚动，长工程里点到的才是目标刻度。
                let viewport_left: f32 = this.timeline_scroll.bounds().origin.x.into();
                let scrolled: f32 = this.timeline_scroll.offset().x.into();
                let x = f32::from(event.position().x) - viewport_left + scrolled;
                let seconds = (x / this.timeline_zoom.max(1.0)).max(0.0) as f64;
                this.daw_seek_to(seconds, cx);
            }))
            .on_drag(RangeDrag, |drag, _, _, cx| cx.new(|_| drag.clone()));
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

        // —— 标记带 ——
        // 独立一行，不叠在标尺上：标尺的单击定位 / 拖框选区照旧工作。
        canvas = canvas.child(self.render_marker_lane(width, cx));

        // —— 轨道行 ——
        // 每展开一条自动化子轨道，两列都各插一行同高的元素，靠同序号对齐。
        for track in &self.project.tracks {
            canvas = canvas.child(self.render_track_row(track, rate, zoom, cx));
            if self.automation_open.contains(&track.id) {
                for lane_id in self.automation_row_lanes(track.id) {
                    canvas = canvas.child(
                        self.render_automation_row(track.id, lane_id, rate, zoom, width, cx),
                    );
                }
            }
        }

        // 主总线的曲线行：左列在同样位置插了同高的行，顺序不能变。
        if self.automation_open.contains(&MASTER_OWNER) {
            for lane_id in self.automation_row_lanes(MASTER_OWNER) {
                canvas = canvas.child(self.render_automation_row(
                    MASTER_OWNER,
                    lane_id,
                    rate,
                    zoom,
                    width,
                    cx,
                ));
            }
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
