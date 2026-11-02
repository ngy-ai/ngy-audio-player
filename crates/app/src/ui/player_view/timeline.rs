//! 多轨时间线视图：工程工具条、刻度、轨道行、片段与播放头。
//!
//! 这一层只做两件事：把 [`Project`] 画成时间线，把界面操作翻译成
//! [`DawEngine`] 的命令。混音、解码、输出都在 `ngy-daw` 里，这里不碰。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{Clip, Track};
use ngy_daw::time::frames_to_seconds;

use super::menu::{MenuAction, menu_item};
use super::timeline_edit::pan_label;
use super::view::PlayerView;

/// 主视图当前展示的是哪一套东西。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewMode {
    /// 原来的播放列表 / 正在播放。
    Player,
    /// 多轨时间线。
    Timeline,
}

/// 拖动片段时带的数据。落点由轨道行的 `on_drag_move` 记下来。
#[derive(Clone)]
struct ClipDrag {
    clip_id: u64,
    title: String,
    /// 鼠标在片段内的抓取位置（像素）。拖拽预览构造时才拿得到，靠共享单元回填，
    /// 落点减去它，片段左边缘才不会跳到鼠标下面。
    grab: Rc<Cell<f32>>,
}

impl Render for ClipDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.title.clone())
    }
}

/// 片段的两端：淡入从起点往右，淡出从终点往左。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FadeEdge {
    In,
    Out,
}

impl FadeEdge {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::In => "淡入",
            Self::Out => "淡出",
        }
    }
}

/// 拖动淡入 / 淡出把手时带的数据。
#[derive(Clone)]
pub(super) struct FadeDrag {
    pub(super) clip_id: u64,
    pub(super) edge: FadeEdge,
}

impl Render for FadeDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.edge.label())
    }
}

/// 时间线每秒占多少像素。
pub(super) const DEFAULT_ZOOM: f32 = 24.0;
/// 左侧轨道头宽度。要放下两个推子和数值，比只有名字时宽一些。
const TRACK_HEAD_WIDTH: f32 = 210.0;
/// 一行轨道的高度：名字 + 增益滑块 + 声像滑块。
const TRACK_HEIGHT: f32 = 84.0;
const RULER_HEIGHT: f32 = 26.0;
/// 每个刻度之间至少留这么多像素，免得标签挤成一团。
const MIN_TICK_GAP: f32 = 64.0;

impl PlayerView {
    pub(super) fn render_timeline(&self, cx: &mut Context<Self>) -> AnyElement {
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
        root.child(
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
        )
        .into_any_element()
    }

    fn render_timeline_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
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

    /// 左侧固定列：轨道名与增益。横向滚动时它不跟着动，否则滚远了就认不出轨。
    fn render_track_heads(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let foreground = theme.foreground;
        let muted_foreground = theme.muted_foreground;

        // 高度由轨道数量撑开；外层纵向滚动负责显示超出视口的部分。
        let mut column = v_flex().w(px(TRACK_HEAD_WIDTH)).flex_none();
        // 和右侧标尺同高，保证第一行轨道对齐。
        column = column.child(
            div()
                .h(px(RULER_HEIGHT))
                .border_b_1()
                .border_color(border)
                .bg(muted.opacity(0.2)),
        );

        for track in &self.project.tracks {
            let track_id = track.id;
            let gain_text = format!("{:+.1}", track.gain_db);
            let pan_text = pan_label(track.pan);
            let mute_active = track.mute;
            let solo_active = track.solo;

            // 推子是按轨道创建的 `Entity`；条目还没补齐时先放空占位，
            // 等 `sync_track_sliders` 跑过就有了。
            let sliders = self.track_sliders.get(&track_id);
            let gain_slider = sliders
                .map(|sliders| Slider::new(&sliders.gain).into_any_element())
                .unwrap_or_else(|| div().into_any_element());
            let pan_slider = sliders
                .map(|sliders| Slider::new(&sliders.pan).into_any_element())
                .unwrap_or_else(|| div().into_any_element());

            let mute = {
                let button = Button::new(format!("daw-mute:{track_id}"))
                    .small()
                    .compact()
                    .label("M")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_track_mute(track_id, cx)),
                    );
                if mute_active {
                    button.primary()
                } else {
                    button.ghost()
                }
            };
            let solo = {
                let button = Button::new(format!("daw-solo:{track_id}"))
                    .small()
                    .compact()
                    .label("S")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_track_solo(track_id, cx)),
                    );
                if solo_active {
                    button.primary()
                } else {
                    button.ghost()
                }
            };

            column = column.child(
                v_flex()
                    .id(format!("daw-track-head:{track_id}"))
                    .h(px(TRACK_HEIGHT))
                    .px_2()
                    .py_1()
                    .justify_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .bg(muted.opacity(0.18))
                    .context_menu({
                        let view = cx.entity().downgrade();
                        move |menu, _, _| {
                            menu.item(menu_item(
                                &view,
                                MenuAction::ResetTrackGain(track_id),
                                "增益归零",
                                None,
                                false,
                            ))
                            .separator()
                            .item(menu_item(
                                &view,
                                MenuAction::RemoveTimelineTrack(track_id),
                                "删除轨道",
                                Some(IconName::Trash),
                                false,
                            ))
                        }
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(foreground)
                                    .child(track.name.clone()),
                            )
                            .child(mute)
                            .child(solo),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(40.0))
                                    .text_xs()
                                    .text_color(muted_foreground)
                                    .child(gain_text),
                            )
                            .child(div().flex_1().min_w_0().child(gain_slider)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(40.0))
                                    .text_xs()
                                    .text_color(muted_foreground)
                                    .child(pan_text),
                            )
                            .child(div().flex_1().min_w_0().child(pan_slider)),
                    ),
            );
        }

        // 没有轨道时给一句提示，而不是一片空白。
        if self.project.tracks.is_empty() {
            column = column.child(
                div()
                    .h(px(TRACK_HEIGHT))
                    .px_3()
                    .py_3()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child("还没有轨道。点上面的「添加轨道…」。"),
            );
        }

        column.into_any_element()
    }

    /// 右侧：标尺 + 轨道行 + 播放头，一起横向滚动。
    fn render_timeline_canvas(&self, cx: &mut Context<Self>) -> AnyElement {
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

        let mut canvas = v_flex().w(px(width)).relative();

        // —— 标尺 ——
        let mut ruler = div()
            .h(px(RULER_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.2));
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

    fn render_track_row(
        &self,
        track: &Track,
        rate: u32,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let primary = theme.primary;
        let foreground = theme.foreground;
        let background = theme.background;

        // 落点横坐标：`on_drag_move` 每动一下写一次，`on_drop` 里读。
        // 两个回调拿不到同一个 `Context`，所以用 `Rc<Cell>` 在旁边传。
        let drop_x = Rc::new(Cell::new(0.0f32));
        let track_id = track.id;

        let mut row = div()
            .id(format!("daw-track:{track_id}"))
            .h(px(TRACK_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border)
            .on_drag_move::<ClipDrag>({
                let drop_x = drop_x.clone();
                move |event, _, _| {
                    let x: f32 = (event.event.position.x - event.bounds.origin.x).into();
                    drop_x.set(x);
                }
            })
            .on_drag_move::<FadeDrag>({
                let drop_x = drop_x.clone();
                move |event, _, _| {
                    let x: f32 = (event.event.position.x - event.bounds.origin.x).into();
                    drop_x.set(x);
                }
            })
            .on_drop({
                let drop_x = drop_x.clone();
                cx.listener(move |this, drag: &ClipDrag, _, cx| {
                    this.drop_clip(drag.clip_id, track_id, drop_x.get(), drag.grab.get(), cx);
                })
            })
            .on_drop({
                let drop_x = drop_x.clone();
                cx.listener(move |this, drag: &FadeDrag, _, cx| {
                    this.drop_fade(drag.clip_id, drag.edge, drop_x.get(), cx);
                })
            });

        for clip in &track.clips {
            let start = frames_to_seconds(clip.start, rate) as f32 * zoom;
            let width = (frames_to_seconds(clip.length, rate) as f32 * zoom).max(2.0);
            let fade_in_px = (frames_to_seconds(clip.fade_in, rate) as f32 * zoom).min(width);
            let fade_out_px = (frames_to_seconds(clip.fade_out, rate) as f32 * zoom).min(width);
            let clip_id = clip.id;
            let title = clip_label(clip);

            let mut element = div()
                .id(format!("daw-clip:{clip_id}"))
                .absolute()
                .left(px(start))
                .top(px(8.0))
                .w(px(width))
                .h(px(TRACK_HEIGHT - 20.0))
                .rounded_md()
                .bg(primary.opacity(0.28))
                .border_1()
                .border_color(primary.opacity(0.55))
                .overflow_hidden()
                .cursor_pointer()
                .on_drag(
                    ClipDrag {
                        clip_id,
                        title: title.clone(),
                        grab: Rc::new(Cell::new(0.0)),
                    },
                    |drag, position, _, cx| {
                        drag.grab.set(f32::from(position.x));
                        cx.new(|_| drag.clone())
                    },
                )
                .context_menu({
                    let view = cx.entity().downgrade();
                    move |menu, _, _| {
                        menu.item(menu_item(
                            &view,
                            MenuAction::SplitClip(clip_id),
                            "在播放头处切分",
                            None,
                            false,
                        ))
                        .separator()
                        .item(menu_item(
                            &view,
                            MenuAction::RemoveClip(clip_id),
                            "删除片段",
                            Some(IconName::Trash),
                            false,
                        ))
                    }
                });

            // 用主背景色盖住两端：左边不透明 → 右边透明，看起来就是一条斜边。
            if fade_in_px > 0.5 {
                element = element.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(px(fade_in_px))
                        .h_full()
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(background, 1.0),
                            linear_color_stop(background, 0.0),
                        )),
                );
            }
            if fade_out_px > 0.5 {
                element = element.child(
                    div()
                        .absolute()
                        .right(px(0.0))
                        .top(px(0.0))
                        .w(px(fade_out_px))
                        .h_full()
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(background, 0.0),
                            linear_color_stop(background, 1.0),
                        )),
                );
            }

            // 把手落在淡入结束点 / 淡出开始点，9px 宽，够点得中。
            let in_left = (fade_in_px - 4.5).clamp(0.0, (width - 9.0).max(0.0));
            let out_left = (width - fade_out_px - 4.5).clamp(0.0, (width - 9.0).max(0.0));

            element = element
                .child(
                    div()
                        .id(format!("daw-fade-in:{clip_id}"))
                        .absolute()
                        .left(px(in_left))
                        .top(px(0.0))
                        .w(px(9.0))
                        .h(px(12.0))
                        .rounded_md()
                        .bg(primary)
                        .cursor_pointer()
                        .on_drag(
                            FadeDrag {
                                clip_id,
                                edge: FadeEdge::In,
                            },
                            |drag, _, _, cx| cx.new(|_| drag.clone()),
                        ),
                )
                .child(
                    div()
                        .id(format!("daw-fade-out:{clip_id}"))
                        .absolute()
                        .left(px(out_left))
                        .top(px(0.0))
                        .w(px(9.0))
                        .h(px(12.0))
                        .rounded_md()
                        .bg(primary)
                        .cursor_pointer()
                        .on_drag(
                            FadeDrag {
                                clip_id,
                                edge: FadeEdge::Out,
                            },
                            |drag, _, _, cx| cx.new(|_| drag.clone()),
                        ),
                )
                .child(div().px_2().text_xs().text_color(foreground).child(title));

            row = row.child(element);
        }

        row.into_any_element()
    }
}

fn clip_label(clip: &Clip) -> String {
    clip.source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("片段")
        .to_string()
}

/// 刻度间隔：取一组「人看着舒服」的秒数，保证相邻刻度至少 `MIN_TICK_GAP` 像素。
fn tick_step(zoom: f32) -> f64 {
    const CANDIDATES: [f64; 12] = [
        0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
    ];
    CANDIDATES
        .into_iter()
        .find(|step| *step as f32 * zoom >= MIN_TICK_GAP)
        .unwrap_or(600.0)
}

fn time_label(seconds: f64) -> String {
    let total = seconds.round() as u64;
    if total < 60 {
        format!("{total}s")
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

#[cfg(test)]
mod tests {
    // 只导入被测的纯函数：`use super::*` 会把 `gpui_kit` 的 `test` 宏带进来，
    // 遮蔽内置的 `#[test]`，导致宏递归展开。
    use super::{MIN_TICK_GAP, tick_step, time_label};
    use ngy_daw::time::seconds_to_frames;

    #[test]
    fn tick_step_is_readable_at_any_zoom() {
        // 4.0 与 400.0 是缩放的两端，见 `timeline_edit` 里的 MIN_ZOOM / MAX_ZOOM。
        for zoom in [4.0, 8.0, 24.0, 100.0, 400.0] {
            let step = tick_step(zoom);
            assert!(
                step as f32 * zoom >= MIN_TICK_GAP || step >= 600.0,
                "zoom {zoom} 时刻度太密：{step}"
            );
        }
    }

    #[test]
    fn time_label_switches_to_minutes() {
        assert_eq!(time_label(0.0), "0s");
        assert_eq!(time_label(59.0), "59s");
        assert_eq!(time_label(60.0), "1:00");
        assert_eq!(time_label(125.0), "2:05");
    }

    #[test]
    fn clip_length_uses_project_frames() {
        // 1.5 秒 @48k 应该是 72000 帧；这和片段放进时间线时的换算一致。
        assert_eq!(seconds_to_frames(1.5, 48_000), 72_000);
    }
}
