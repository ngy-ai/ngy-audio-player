//! 自动化子轨道的渲染：左侧条带 + 右侧曲线行。
//!
//! 两条列各自是一条独立子链，靠「同序号、同高度」对齐，所以每插入一行 60px，
//! 两边都必须插；高度常量只从 `geometry` 取一次。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{AutomationMode, Curve};

use super::super::menu::{MenuAction, menu_item};
use super::super::view::PlayerView;
use super::geometry::{
    HIT_RADIUS, LANE_HEIGHT, curve_label, curve_polyline, frames_to_x, value_to_y,
};
use super::types::AutoPointDrag;

impl PlayerView {
    /// 右侧曲线行。`lane_id` 为 `None` 时画一条「还没有曲线」的占位行。
    ///
    /// `owner_id` 是轨 id 或主总线的哨兵：曲线只记 owner，两处渲染同一套。
    pub(crate) fn render_automation_row(
        &self,
        owner_id: u64,
        lane_id: Option<u64>,
        rate: u32,
        zoom: f32,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let primary = theme.primary;
        let foreground = theme.foreground;
        let background = theme.background;
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;

        let Some(lane_id) = lane_id else {
            return div()
                .id(format!("daw-auto-empty:{owner_id}"))
                .test_support()
                .h(px(LANE_HEIGHT))
                .w_full()
                .relative()
                .border_b_1()
                .border_color(border)
                .bg(muted.opacity(0.06))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    if !event.standard_click() || event.click_count() < 2 {
                        return;
                    }
                    let x = this.automation_local_x(f32::from(event.position().x));
                    this.add_automation_point(owner_id, None, x, cx);
                }))
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child("双击建立增益自动化曲线"),
                )
                .into_any_element();
        };

        let Some(lane) = self
            .project
            .automation
            .iter()
            .find(|lane| lane.id == lane_id)
        else {
            // 曲线在别处被删掉了：画一条空的，别让两列高度对不上。
            return div()
                .h(px(LANE_HEIGHT))
                .w_full()
                .border_b_1()
                .border_color(border)
                .into_any_element();
        };

        // 采样密度约每 2px 一个点，上限 1024：长工程缩放拉满时不画上万段。
        let steps = ((width / 2.0) as usize).clamp(2, 1024);
        let polyline = curve_polyline(lane, width, rate, zoom, steps);
        let lane_label = self.automation_lane_title(lane);
        let point_data: Vec<(f32, f32, Curve, bool)> = lane
            .points
            .iter()
            .enumerate()
            .map(|(index, point)| {
                (
                    frames_to_x(point.position, rate, zoom),
                    value_to_y(point.value, lane),
                    point.curve,
                    self.automation_selected == Some((lane_id, index)),
                )
            })
            .collect();

        let mut row = div()
            .id(format!("daw-auto-row:{lane_id}"))
            .test_support()
            .h(px(LANE_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.06))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if !event.standard_click() {
                    return;
                }
                let x = this.automation_local_x(f32::from(event.position().x));
                if event.click_count() >= 2 {
                    this.add_automation_point(owner_id, Some(lane_id), x, cx);
                } else {
                    this.select_automation_point(lane_id, x, cx);
                }
            }))
            // 右键命中：菜单项在绘制时就固定了，只能先把命中的点记到视图上，
            // 等菜单分发时再读。挂在整行而不是 10px 的点上，右键不必瞄得很准。
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let x = this.automation_local_x(f32::from(event.position.x));
                    this.select_automation_point(lane_id, x, cx);
                    this.automation_context = this.automation_selected;
                }),
            )
            // 拖点：落点、Shift / Alt 都存在载荷里，子轨道重绘不会把它们冲掉。
            .on_drag_move::<AutoPointDrag>(move |event, _, cx| {
                let shift = event.event.modifiers.shift;
                let alt = event.event.modifiers.alt;
                let x: f32 = (event.event.position.x - event.bounds.origin.x).into();
                let y: f32 = (event.event.position.y - event.bounds.origin.y).into();
                let drag = event.drag(cx);
                if drag.lane != lane_id {
                    return;
                }
                drag.at.set(Some((x, y)));
                drag.fine.set(shift);
                drag.alt.set(alt);
            })
            .on_drop(cx.listener(|this, drag: &AutoPointDrag, _, cx| {
                this.apply_automation_drop(drag, cx);
            }))
            // `context_menu` 返回的是另一个元素类型，必须放在链尾。
            .context_menu({
                let view = cx.entity().downgrade();
                move |menu, _, _| {
                    menu.item(menu_item(
                        &view,
                        MenuAction::RemoveSelectedAutomationPoint,
                        "删除自动化点",
                        Some(IconName::Trash),
                        false,
                    ))
                    .separator()
                    .item(menu_item(
                        &view,
                        MenuAction::SetSelectedAutomationCurve(Curve::Linear),
                        "段间过渡：线性",
                        None,
                        false,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::SetSelectedAutomationCurve(Curve::Hold),
                        "段间过渡：阶跃",
                        None,
                        false,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::SetSelectedAutomationCurve(Curve::Exponential),
                        "段间过渡：指数",
                        None,
                        false,
                    ))
                }
            });

        // 折线：只画采样出来的形状，插值一律来自 `automation::value_at`。
        if polyline.len() >= 2 {
            let line = primary;
            row = row.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        let mut builder = PathBuilder::stroke(px(1.5));
                        for (index, (tx, ty)) in polyline.iter().enumerate() {
                            let at =
                                point(bounds.origin.x + px(w * tx), bounds.origin.y + px(h * ty));
                            if index == 0 {
                                builder.move_to(at);
                            } else {
                                builder.line_to(at);
                            }
                        }
                        if let Ok(path) = builder.build() {
                            window.paint_path(path, line);
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        }

        for (index, (x, y, curve, selected)) in point_data.into_iter().enumerate() {
            if x < -HIT_RADIUS || x > width + HIT_RADIUS {
                continue;
            }
            let drag_label = format!("{} · {}", lane_label, curve_label(curve));
            row = row.child(
                div()
                    .id(format!("daw-auto-point:{lane_id}:{index}"))
                    .test_support()
                    .absolute()
                    .left(px(x - HIT_RADIUS))
                    .top(px(y - HIT_RADIUS))
                    .w(px(HIT_RADIUS * 2.0))
                    .h(px(HIT_RADIUS * 2.0))
                    .rounded_md()
                    .bg(if selected { primary } else { foreground })
                    .border_1()
                    .border_color(background)
                    .cursor_pointer()
                    .on_drag(
                        AutoPointDrag::new(lane_id, index, drag_label),
                        |drag, position, _, cx| {
                            drag.grab.set(f32::from(position.x));
                            cx.new(|_| drag.clone())
                        },
                    ),
            );
        }

        row.into_any_element()
    }

    /// 左侧条带：参数名、模式、点数、选中点的曲率，以及折叠 / 补曲线按钮。
    pub(crate) fn render_automation_head(
        &self,
        owner_id: u64,
        lane_id: Option<u64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let foreground = theme.foreground;

        let Some(lane_id) = lane_id else {
            return div()
                .id(format!("daw-auto-head-empty:{owner_id}"))
                .h(px(LANE_HEIGHT))
                .w_full()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(border)
                .bg(muted.opacity(0.28))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child("还没有自动化曲线"),
                )
                .into_any_element();
        };

        let Some(lane) = self
            .project
            .automation
            .iter()
            .find(|lane| lane.id == lane_id)
        else {
            return div()
                .h(px(LANE_HEIGHT))
                .w_full()
                .border_b_1()
                .border_color(border)
                .into_any_element();
        };

        let title = format!(
            "{} · {}",
            self.automation_lane_title(lane),
            lane.mode.label()
        );
        let selected_curve = self
            .automation_selected
            .filter(|(id, _)| *id == lane_id)
            .and_then(|(_, index)| lane.points.get(index))
            .map(|point| curve_label(point.curve));
        let detail = match selected_curve {
            Some(curve) => format!("{} 点 · 选中 {}", lane.points.len(), curve),
            None => format!("{} 点", lane.points.len()),
        };
        let missing = self.missing_automation_param(owner_id);

        let fold = Button::new(format!("daw-auto-fold:{owner_id}"))
            .small()
            .compact()
            .label("−")
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_automation_lane(owner_id, cx)));

        let mut first_row = h_flex().items_center().gap_1().child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(foreground)
                .child(title),
        );
        if let Some(param) = missing {
            first_row = first_row.child(
                Button::new(format!("daw-auto-add:{owner_id}"))
                    .small()
                    .compact()
                    .label("+")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_automation_lane(owner_id, param, cx)
                    })),
            );
        }
        // 槽级曲线没有轨道头右键菜单可走（那套菜单按 `gain` / `pan` 找曲线），
        // 模式切换放在自己的行头上。
        if lane.target.slot_id != 0 {
            let mode = lane.mode;
            first_row = first_row.child(
                Button::new(format!("daw-auto-mode:{lane_id}"))
                    .small()
                    .compact()
                    .label(mode_short(mode))
                    .tooltip("点一下切模式：关 → 只读 → 触摸 → 锁存 → 写入")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cycle_automation_lane_mode(lane_id, cx)
                    })),
            );
        }
        first_row = first_row.child(fold);

        v_flex()
            .id(format!("daw-auto-head:{lane_id}"))
            .h(px(LANE_HEIGHT))
            .w_full()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.28))
            .child(first_row)
            .child(div().text_xs().text_color(muted_foreground).child(detail))
            .into_any_element()
    }
}

/// 模式按钮上的单字：行头本来就窄，`只读` / `触摸` 放不下。
fn mode_short(mode: AutomationMode) -> &'static str {
    match mode {
        AutomationMode::Off => "关",
        AutomationMode::Read => "读",
        AutomationMode::Touch => "触",
        AutomationMode::Write => "写",
        AutomationMode::Latch => "锁",
    }
}
