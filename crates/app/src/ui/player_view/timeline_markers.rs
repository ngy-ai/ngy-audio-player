//! 时间线标记：独立的一条标记带，负责绘制、命中与增删改。
//!
//! 标记带是标尺**下方的兄弟行**，不是标尺的子元素：标尺自己已经有
//! 「单击定位 / 拖框选区」，把标记塞进去会互相抢事件。左右两列各插一行同高
//! 元素，靠同一个纵向滚动句柄对齐（和自动化子轨道一个办法）。
//!
//! 工程里可能有上千个标记，只画视口内那一小段；位置一律存工程帧，
//! 像素只在「画在哪 / 点在哪」这一层出现。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{Marker, segment_ranges};
use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::menu::{MenuAction, menu_item};
use super::timeline::MARKER_HEIGHT;
use super::view::PlayerView;

/// 一次最多画多少个标记。缩到极小、工程极长时防止一帧建上千个元素。
const MAX_VISIBLE_MARKERS: usize = 200;
/// 视口两侧各多留这么宽，滚到一半的标记不会突然出现 / 消失。
const MARKER_MARGIN: f32 = 160.0;
/// 标记块的点击宽度：窄标记也要点得中。
const MARKER_MIN_WIDTH: f32 = 12.0;

/// 拖标记时带的数据。`at` 是松手时的窗口横坐标，由画布外壳的
/// `on_drag_move` 持续更新——拖出标记带高度也不会丢落点。
#[derive(Clone)]
pub(crate) struct MarkerDrag {
    pub(crate) id: u64,
    pub(crate) grab: Rc<Cell<f32>>,
    pub(crate) at: Rc<Cell<Option<f32>>>,
    pub(crate) fine: Rc<Cell<bool>>,
    pub(crate) applied: Rc<Cell<bool>>,
}

impl MarkerDrag {
    pub(crate) fn new(id: u64) -> Self {
        Self {
            id,
            grab: Rc::new(Cell::new(0.0)),
            at: Rc::new(Cell::new(None)),
            fine: Rc::new(Cell::new(false)),
            applied: Rc::new(Cell::new(false)),
        }
    }
}

impl Render for MarkerDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child("移动标记")
    }
}

/// 工程帧 → 标记带里的横坐标。
fn marker_x(frames: Frames, rate: u32, zoom: f32) -> f32 {
    frames_to_seconds(frames, rate) as f32 * zoom
}

/// 只挑出落在 `[from_x, to_x]` 里的标记，最多 `limit` 个。
///
/// 纯函数：视口裁剪这件事必须能脱离窗口单测，否则「1000 个标记仍可交互」
/// 只能靠肉眼看。工程里的标记不保证有序，所以按原顺序返回，绘制时各自绝对定位。
pub(crate) fn visible_markers(
    markers: &[Marker],
    rate: u32,
    zoom: f32,
    from_x: f32,
    to_x: f32,
    limit: usize,
) -> Vec<&Marker> {
    let mut out = Vec::new();
    for marker in markers {
        let x = marker_x(marker.position, rate, zoom);
        if x < from_x || x > to_x {
            continue;
        }
        out.push(marker);
        if out.len() >= limit {
            break;
        }
    }
    out
}

impl PlayerView {
    /// 右侧画布的标记带：一行，里面是绝对定位的标记块。
    pub(crate) fn render_marker_lane(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let primary = theme.primary;
        let background = theme.background;
        let border = theme.border;
        let muted_foreground = theme.muted_foreground;
        let zoom = self.timeline_zoom;
        let rate = self.project.sample_rate;

        let (from_x, to_x) = self.visible_x_range();
        let mut lane = div()
            .id("daw-marker-lane")
            .test_support()
            .w(px(width))
            .h(px(MARKER_HEIGHT))
            .relative()
            .border_b_1()
            .border_color(border)
            .bg(theme.muted.opacity(0.08))
            // 双击空白处直接打点；右键先把位置记下来，菜单项绘制时才知道点在哪。
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if !event.standard_click() || event.click_count() < 2 {
                    return;
                }
                let frames = this.marker_frames_from_window_x(f32::from(event.position().x));
                this.add_marker(frames, "", cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.marker_context_frame =
                        Some(this.marker_frames_from_window_x(f32::from(event.position.x)));
                    cx.notify();
                }),
            )
            .context_menu({
                let view = cx.entity().downgrade();
                let no_selection = self.selected_marker.is_none();
                move |menu, _, _| {
                    menu.item(menu_item(
                        &view,
                        MenuAction::AddMarkerHere,
                        "在此处加标记",
                        Some(IconName::Plus),
                        false,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::AddMarkerAtPlayhead,
                        "在播放头处加标记（M）",
                        None,
                        false,
                    ))
                    .separator()
                    .item(menu_item(
                        &view,
                        MenuAction::RemoveSelectedMarker,
                        "删除选中的标记",
                        Some(IconName::Trash),
                        no_selection,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::SelectMarkerSegment,
                        "把当前标记区间设为导出区间",
                        None,
                        false,
                    ))
                }
            });

        for marker in visible_markers(
            &self.project.markers,
            rate,
            zoom,
            from_x - MARKER_MARGIN,
            to_x + MARKER_MARGIN,
            MAX_VISIBLE_MARKERS,
        ) {
            let id = marker.id;
            let x = marker_x(marker.position, rate, zoom);
            let label = marker.display_name().to_string();
            let selected = self.selected_marker == Some(id);
            lane = lane.child(
                div()
                    .id(format!("daw-marker:{id}"))
                    .test_support()
                    .absolute()
                    .left(px(x))
                    .top(px(2.0))
                    .h(px(MARKER_HEIGHT - 5.0))
                    .min_w(px(MARKER_MIN_WIDTH))
                    .max_w(px(150.0))
                    .px_1()
                    .truncate()
                    .text_xs()
                    .rounded_sm()
                    .bg(if selected {
                        primary
                    } else {
                        primary.opacity(0.6)
                    })
                    .text_color(background)
                    .cursor_pointer()
                    .child(label)
                    // 点标记 = 选中 + 定位；拦住冒泡，免得标记带自己也处理一次双击。
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if !event.standard_click() {
                            return;
                        }
                        cx.stop_propagation();
                        this.selected_marker = Some(id);
                        this.seek_to_marker(id, cx);
                    }))
                    .on_drag(MarkerDrag::new(id), |drag, position, _, cx| {
                        drag.grab.set(f32::from(position.x));
                        cx.new(|_| drag.clone())
                    })
                    .context_menu({
                        let view = cx.entity().downgrade();
                        move |menu, _, _| {
                            menu.item(menu_item(
                                &view,
                                MenuAction::RenameMarker(id),
                                "重命名标记…",
                                Some(IconName::PencilLine),
                                false,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::RemoveMarker(id),
                                "删除标记",
                                Some(IconName::Trash),
                                false,
                            ))
                        }
                    }),
            );
        }

        // 没有标记时给一句提示，免得这一行看起来是坏掉的空白。
        if self.project.markers.is_empty() {
            lane = lane.child(
                div()
                    .absolute()
                    .left(px(8.0))
                    .top(px(4.0))
                    .text_xs()
                    .text_color(muted_foreground)
                    .child("双击打标记 · M 在播放头打点"),
            );
        }
        lane.into_any_element()
    }

    /// 左侧固定列的对应行：标记数量 + 加一个 + 按钮。
    pub(crate) fn render_marker_head(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let count = self.project.markers.len();
        div()
            .w_full()
            .h(px(MARKER_HEIGHT))
            .flex()
            .items_center()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.muted.opacity(0.08))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("标记 · {count}")),
            )
            .child(
                Button::new("daw-marker-add")
                    .small()
                    .compact()
                    .ghost()
                    .label("+")
                    .tooltip("在播放头处打标记（M）")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.add_marker_at_playhead(cx);
                    })),
            )
            .into_any_element()
    }

    /// 视口在画布坐标系里覆盖的横向范围。
    ///
    /// 布局还没跑完时（比如无窗口测试）bounds 是 0，退化成前 4096 像素，
    /// 至少要能把标记画出来，不能整条带空着。
    fn visible_x_range(&self) -> (f32, f32) {
        let bounds = self.timeline_scroll.bounds();
        let viewport: f32 = bounds.size.width.into();
        let scrolled: f32 = self.timeline_scroll.offset().x.into();
        let span = if viewport > 0.0 { viewport } else { 4096.0 };
        (scrolled, scrolled + span)
    }

    /// 窗口横坐标 → 工程帧。和标尺单击用的是同一套换算。
    fn marker_frames_from_window_x(&self, window_x: f32) -> Frames {
        let viewport_left: f32 = self.timeline_scroll.bounds().origin.x.into();
        let scrolled: f32 = self.timeline_scroll.offset().x.into();
        let x = (window_x - viewport_left + scrolled).max(0.0);
        seconds_to_frames(
            (x / self.timeline_zoom.max(1.0)) as f64,
            self.project.sample_rate,
        )
    }

    /// 在播放头处打点，返回新标记 id（`M` / `Shift+M` / + 按钮共用）。
    pub(crate) fn add_marker_at_playhead(&mut self, cx: &mut Context<Self>) -> u64 {
        let frames = self.playhead_frames().unwrap_or(0);
        self.add_marker(frames, "", cx)
    }

    /// 右键菜单里的「在此处加标记」。
    pub(crate) fn add_marker_here(&mut self, cx: &mut Context<Self>) -> u64 {
        let frames = self.marker_context_frame.unwrap_or(0);
        self.add_marker(frames, "", cx)
    }

    fn add_marker(&mut self, position: Frames, name: &str, cx: &mut Context<Self>) -> u64 {
        self.push_undo();
        let id = self.project.add_marker(position, name);
        self.selected_marker = Some(id);
        self.sync_project();
        self.daw_notice = Some((
            format!(
                "已打标记 · {:.2}s",
                frames_to_seconds(position, self.project.sample_rate)
            ),
            Instant::now(),
        ));
        cx.notify();
        id
    }

    /// 选中并跳到某个标记。定位交给现有的 `daw_seek_to`：帧↔秒在
    /// `ngy_daw::time` 里是精确往返，标记落在工程内时误差为 0。
    pub(crate) fn seek_to_marker(&mut self, id: u64, cx: &mut Context<Self>) -> Option<Frames> {
        let frames = self.project.marker(id)?.position;
        self.selected_marker = Some(id);
        self.daw_seek_to(frames_to_seconds(frames, self.project.sample_rate), cx);
        Some(frames)
    }

    /// 改名。空名是合法的（显示成「标记」），只有 id 不存在才不压撤销栈。
    pub(crate) fn rename_marker(&mut self, id: u64, name: &str, cx: &mut Context<Self>) -> bool {
        if self.project.marker(id).is_none() {
            return false;
        }
        self.push_undo();
        self.project.rename_marker(id, name.trim());
        self.sync_project();
        cx.notify();
        true
    }

    pub(crate) fn remove_marker(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        if self.project.marker(id).is_none() {
            return false;
        }
        self.push_undo();
        self.project.remove_marker(id);
        if self.selected_marker == Some(id) {
            self.selected_marker = None;
        }
        self.sync_project();
        cx.notify();
        true
    }

    pub(crate) fn remove_selected_marker(&mut self, cx: &mut Context<Self>) -> bool {
        match self.selected_marker {
            Some(id) => self.remove_marker(id, cx),
            None => false,
        }
    }

    /// 拖标记松手：把自己从吸附候选里剔掉，否则会吸回原位。
    pub(crate) fn apply_marker_drop(&mut self, drag: &MarkerDrag, cx: &mut Context<Self>) {
        if drag.applied.replace(true) {
            return;
        }
        let Some(window_x) = drag.at.get() else {
            return;
        };
        let raw = self.marker_frames_from_window_x(window_x - drag.grab.get());
        let frames = self
            .snap_marker_frame(raw, drag.id, drag.fine.get())
            .position;
        self.move_marker(drag.id, frames, cx);
    }

    /// 改位置（也供键盘 / 测试直接调用）。
    pub(crate) fn move_marker(&mut self, id: u64, frames: Frames, cx: &mut Context<Self>) -> bool {
        if self.project.marker(id).is_none() {
            return false;
        }
        self.push_undo();
        self.project.set_marker_position(id, frames);
        self.selected_marker = Some(id);
        self.sync_project();
        self.daw_notice = Some((
            format!(
                "标记移到 {:.2}s",
                frames_to_seconds(frames, self.project.sample_rate)
            ),
            Instant::now(),
        ));
        cx.notify();
        true
    }

    /// 把播放头所在的标记区间设成导出 / 循环区间（分段导出的界面入口）。
    pub(crate) fn select_marker_segment(&mut self, cx: &mut Context<Self>) -> bool {
        let segments = segment_ranges(&self.project.markers, self.project.length());
        let playhead = self.playhead_frames().unwrap_or(0);
        let Some(segment) = segments
            .iter()
            .copied()
            .find(|(start, end)| playhead >= *start && playhead < *end)
        else {
            return false;
        };
        self.export_range = Some(segment);
        self.mark_selection_loop_dirty();
        self.daw_notice = Some(("已按相邻标记设置导出区间".into(), Instant::now()));
        cx.notify();
        true
    }

    /// 命名输入。照播放列表命名框的写法：`on_ok` 里读输入框，空名不关框。
    pub(crate) fn open_marker_name_dialog(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(marker) = self.project.marker(id) else {
            return;
        };
        let initial = marker.name.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial)
                .placeholder("标记名称")
        });
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title("重命名标记")
                .description("名字只用于辨认，不影响位置、吸附和导出。")
                .ok_text("保存")
                .cancel_text("取消")
                .child(Input::new(&input))
                .on_ok({
                    let input = input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let name = input.read(cx).value().trim().to_string();
                        let Some(view) = view.upgrade() else {
                            return true;
                        };
                        view.update(cx, |this, cx| {
                            this.rename_marker(id, &name, cx);
                        });
                        true
                    }
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `use gpui_kit::*` 把 GPUI 的 `test` 属性带进作用域，盖掉了 std 的那个。
    use core::prelude::v1::test;

    fn markers(count: usize, rate: u32) -> Vec<Marker> {
        (0..count)
            .map(|index| Marker::new(index as u64 + 1, (index as u64 + 1) * rate as u64, ""))
            .collect()
    }

    #[test]
    fn a_thousand_markers_only_draw_the_visible_ones() {
        let rate = 48_000;
        let all = markers(1_000, rate);
        // 800px 视口、24px/s：只覆盖 33 秒左右，也就是 33 个标记。
        let visible = visible_markers(&all, rate, 24.0, 0.0, 800.0, MAX_VISIBLE_MARKERS);
        assert!(
            visible.len() <= 34,
            "视口外不该建元素，实际 {} 个",
            visible.len()
        );
        // 滚动到 500 秒处，画出来的应该是另一批。
        let shifted = visible_markers(&all, rate, 24.0, 500.0 * 24.0, 500.0 * 24.0 + 800.0, 200);
        assert!(
            shifted
                .iter()
                .all(|marker| marker.position > 490 * rate as u64)
        );
        assert!(!shifted.is_empty(), "滚过去之后要能看到后半段的标记");
    }

    #[test]
    fn the_visible_count_is_capped_even_when_markers_are_dense() {
        let rate = 48_000;
        let dense: Vec<Marker> = (0..1_000)
            .map(|index| Marker::new(index as u64 + 1, index as u64, ""))
            .collect();
        let visible = visible_markers(&dense, rate, 24.0, 0.0, 800.0, MAX_VISIBLE_MARKERS);
        assert_eq!(visible.len(), MAX_VISIBLE_MARKERS, "极端密度要有上限");
    }

    #[test]
    fn a_marker_seek_round_trips_to_the_exact_frame() {
        let rate = 48_000;
        for frames in [0, 1, 47_999, 48_000, 123_456_789] {
            let seconds = frames_to_seconds(frames, rate);
            assert_eq!(seconds_to_frames(seconds, rate), frames, "位置 {frames}");
        }
    }

    #[test]
    fn segments_cover_the_project_from_zero_to_the_end() {
        let rate = 48_000;
        let all = markers(3, rate);
        let segments = segment_ranges(&all, 5 * rate as u64);
        assert_eq!(segments.len(), 4);
        assert_eq!(segments[0].0, 0);
        assert_eq!(segments.last().unwrap().1, 5 * rate as u64);
        for pair in segments.windows(2) {
            assert_eq!(pair[0].1, pair[1].0, "相邻区间必须首尾相接");
        }
    }
}
