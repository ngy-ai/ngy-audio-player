//! 效果槽参数对话框：一个槽一页。
//!
//! 滑动只写参数快照，松手才落进工程：和混音器上的推子同一条规则。
//! 参数表在 `param_field`（编号、范围、读写工程字段），这里只管布局与交互。

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{EffectKind, EffectSlot};

use super::super::view::PlayerView;
use super::param_field::ParamField;
use super::plugin_params::PluginFieldSlider;
use super::{SlotOwner, mixer_menu_item, slider_number};

struct FieldSlider {
    field: ParamField,
    state: Entity<SliderState>,
}

pub(super) struct SlotParamsPanel {
    view: WeakEntity<PlayerView>,
    owner: SlotOwner,
    slot_id: u64,
    fields: Vec<FieldSlider>,
    plugin_fields: Vec<PluginFieldSlider>,
}

impl SlotParamsPanel {
    fn new(
        view: WeakEntity<PlayerView>,
        owner: SlotOwner,
        slot: &EffectSlot,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut fields = Vec::new();
        let slot_id = slot.id;
        for field in ParamField::for_kind(&slot.kind) {
            let (min, max, step) = field.range();
            let initial = field.value(&slot.params);
            let state = cx.new(move |_| {
                SliderState::new()
                    .min(min)
                    .max(max)
                    .step(step)
                    .default_value(initial)
            });
            let view_for_slider = view.clone();
            cx.subscribe(&state, move |_, _, event: &SliderEvent, cx| {
                let released = matches!(event, SliderEvent::Release(_));
                let value = match event {
                    SliderEvent::Change(value) | SliderEvent::Release(value) => {
                        slider_number(value)
                    }
                };
                let Some(value) = value else {
                    return;
                };
                let Some(view) = view_for_slider.upgrade() else {
                    return;
                };
                view.update(cx, |this, cx| {
                    this.apply_slot_param(owner, slot_id, field, value, released, cx)
                });
            })
            .detach();
            fields.push(FieldSlider { field, state });
        }
        let plugin_fields = super::plugin_params::build(view.clone(), owner, slot, cx);
        // 回放值每拍都在变，而对话框是独立实体：跟着视图的通知重画一次，
        // 否则「自动 …」会停在打开对话框那一刻的读数上。
        if let Some(view) = view.upgrade() {
            cx.observe(&view, |_, _, cx| cx.notify()).detach();
        }
        Self {
            view,
            owner,
            slot_id,
            fields,
            plugin_fields,
        }
    }

    fn field_row(&self, entry: &FieldSlider, cx: &mut Context<Self>) -> AnyElement {
        let value = slider_number(&entry.state.read(cx).value()).unwrap_or_default();
        let field = entry.field;
        let owner = self.owner;
        let slot_id = self.slot_id;
        let primary = cx.theme().primary;
        // 曲线在回放时，滑块停在手动值上，真正在走的那个数补在右边。
        let auto = self.view.upgrade().and_then(|view| {
            view.read(cx).automation_playing_value(
                owner.owner_id(),
                slot_id,
                &field.automation_id(),
            )
        });
        let mut trailing = h_flex().gap_1().items_center().child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(field.format(value)),
        );
        if let Some(auto) = auto {
            trailing = trailing.child(
                div()
                    .text_xs()
                    .text_color(primary)
                    .child(format!("自动 {}", field.format(auto))),
            );
        }
        // 主总线的槽参数与轨道走同一个入口：曲线行固定排在所有轨道之后，
        // 建出来就能看见（`timeline::canvas` 里那一行）。
        let param = field.automation_id();
        trailing = trailing.child(
            Button::new(format!("daw-slot-auto:{slot_id}:{param}"))
                .small()
                .compact()
                .ghost()
                .label("曲线")
                .tooltip("给这个参数建一条自动化曲线")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let view = this.view.clone();
                    let _ = view.update(cx, |view, cx| {
                        view.add_slot_automation_lane(owner, slot_id, &param, cx)
                    });
                    cx.notify();
                })),
        );
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .child(div().text_xs().child(field.label()))
                    .child(trailing),
            )
            .child(Slider::new(&entry.state))
            .into_any_element()
    }
}

impl Render for SlotParamsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let primary = theme.primary;

        // 布尔量与侧链每次从工程里读：撤销或别处改过之后，这里不会停在旧状态。
        let slot = self.view.upgrade().and_then(|view| {
            let view = view.read(cx);
            view.mixer_slot(self.owner, self.slot_id).cloned()
        });
        let Some(slot) = slot else {
            return div()
                .p_3()
                .text_sm()
                .child("这个效果槽已经被删掉了。")
                .into_any_element();
        };

        let owner = self.owner;
        let slot_id = self.slot_id;
        let enabled = slot.enabled;
        let mut toggles = h_flex().w_full().gap_3().items_center().child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().text_xs().child("启用"))
                .child(
                    Switch::new("daw-mixer-slot-enabled")
                        .checked(enabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.view.update(cx, |view, cx| {
                                view.set_mixer_effect_enabled(owner, slot_id, !enabled, cx)
                            });
                            cx.notify();
                        })),
                ),
        );

        // 限幅不是独立的效果类型，只是压缩的极端档，所以只给压缩器看。
        if slot.kind == EffectKind::Compressor {
            let limiter = slot.params.limiter;
            toggles = toggles.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().child("限幅"))
                    .child(
                        Switch::new("daw-mixer-slot-limiter")
                            .checked(limiter)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.view.update(cx, |view, cx| {
                                    view.set_slot_limiter(owner, slot_id, !limiter, cx)
                                });
                                cx.notify();
                            })),
                    ),
            );
        }

        // 侧链只给轨道上的槽：主总线没有输入源可选。
        let mut sidechain_row = h_flex().w_full().gap_2().items_center();
        if let SlotOwner::Track(track_id) = owner {
            let candidates = self
                .view
                .upgrade()
                .map(|view| view.read(cx).sidechain_candidates(track_id, slot_id))
                .unwrap_or_default();
            let current = slot.params.sidechain;
            // 名字从工程里直接读：候选列表会排除成环目标，当前源不一定在里面。
            let current_label = match current {
                None => "自身".to_string(),
                Some(source) => self
                    .view
                    .upgrade()
                    .and_then(|view| {
                        view.read(cx)
                            .project
                            .track(source)
                            .map(|track| track.name.clone())
                    })
                    .unwrap_or_else(|| format!("轨 {source}")),
            };
            let panel = cx.entity().downgrade();
            sidechain_row = sidechain_row
                .child(div().text_xs().child("侧链检测"))
                .child(
                    Button::new("daw-mixer-slot-sidechain")
                        .small()
                        .compact()
                        .ghost()
                        .label(current_label)
                        .tooltip("压缩器 / 噪声门用哪条轨的信号做检测")
                        .dropdown_menu({
                            let view = self.view.clone();
                            let panel = panel.clone();
                            move |menu, _, _| {
                                let mut menu = menu.item(mixer_menu_item(
                                    &view,
                                    "自身",
                                    current.is_none(),
                                    {
                                        let panel = panel.clone();
                                        move |this, _, cx| {
                                            this.set_slot_sidechain(owner, slot_id, None, cx);
                                            refresh_panel(&panel, cx);
                                        }
                                    },
                                ));
                                for (id, name) in &candidates {
                                    let id = *id;
                                    let view = view.clone();
                                    let panel = panel.clone();
                                    menu = menu.item(mixer_menu_item(
                                        &view,
                                        name.clone(),
                                        current == Some(id),
                                        move |this, _, cx| {
                                            this.set_slot_sidechain(owner, slot_id, Some(id), cx);
                                            refresh_panel(&panel, cx);
                                        },
                                    ));
                                }
                                menu
                            }
                        }),
                );
        }

        let mut rows = v_flex().w_full().gap_3();
        for entry in &self.fields {
            rows = rows.child(self.field_row(entry, cx));
        }
        for entry in &self.plugin_fields {
            rows = rows.child(super::plugin_params::row(
                entry,
                self.view.clone(),
                self.owner,
                self.slot_id,
                cx,
            ));
        }
        if self.fields.is_empty() && self.plugin_fields.is_empty() && !slot.kind.is_builtin() {
            rows = rows.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("这个插件没有自报可调参数（也可能没装上，槽已旁通）"),
            );
        }

        v_flex()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(primary)
                            .child(slot.kind.label().to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(muted)
                            .child("拖动实时生效；松手才写进工程"),
                    ),
            )
            .child(toggles)
            .child(sidechain_row)
            .child(div().w_full().border_t_1().border_color(border))
            .child(rows)
            .into_any_element()
    }
}

/// 菜单点完通知面板重画：菜单的 `cx` 到不了面板，只能自己递一次。
fn refresh_panel(panel: &WeakEntity<SlotParamsPanel>, cx: &mut App) {
    if let Some(panel) = panel.upgrade() {
        panel.update(cx, |_, cx| cx.notify());
    }
}

impl PlayerView {
    /// 打开某个槽的参数对话框。
    pub(super) fn open_mixer_slot_params(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.mixer_slot(owner, slot_id).cloned() else {
            return;
        };
        let title = format!("效果参数：{}", slot.kind.label());
        let view = cx.entity().downgrade();
        let panel = cx.new(|cx| SlotParamsPanel::new(view, owner, &slot, cx));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .close_button(true)
                .title(title.clone())
                .ok_text("关闭")
                .child(panel.clone())
        });
    }

    /// 参数的一帧。`released` 为假时只写快照。
    fn apply_slot_param(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        field: ParamField,
        value: f32,
        released: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(engine) = &self.daw {
            let param = field.param_id();
            match owner {
                SlotOwner::Track(id) => engine.set_effect_param(id, slot_id, param, value),
                SlotOwner::Master => engine.set_master_effect_param(slot_id, param, value),
            }
        }

        // 拖动开始：这次要不要录自动化，决定撤销快照由谁来压。
        // 要录时由录制压一份（覆盖整段动作），否则这里压（拖动前的值）。
        if !released
            && self
                .slot_param_drag
                .is_none_or(|drag| drag.0 != slot_id || drag.1 != field.param_id())
        {
            let lane =
                self.automation_record_lane_slot(owner.owner_id(), slot_id, &field.automation_id());
            self.slot_param_drag = Some((slot_id, field.param_id(), lane.is_some()));
            if let Some(lane) = lane {
                self.begin_automation_write(lane, false);
            }
        }

        if !released {
            return;
        }
        let recorded = self.slot_param_drag.take().is_some_and(|drag| drag.2);
        self.end_manual_write(cx);

        // 松手才落进工程：工程只在这一次之后才变脏。
        let unchanged = self
            .mixer_slot(owner, slot_id)
            .is_none_or(|slot| (field.value(&slot.params) - value).abs() < f32::EPSILON);
        if unchanged {
            return;
        }
        if !recorded {
            self.push_undo();
        }
        let slot = match owner {
            SlotOwner::Track(id) => self
                .project
                .track_mut(id)
                .and_then(|track| track.effects.iter_mut().find(|slot| slot.id == slot_id)),
            SlotOwner::Master => self
                .project
                .master_mut()
                .effects
                .iter_mut()
                .find(|slot| slot.id == slot_id),
        };
        if let Some(slot) = slot {
            field.apply(&mut slot.params, value);
        }
        self.sync_project();
        cx.notify();
    }

    /// 限幅开关：结构里的一个布尔量，点一下就是一步编辑。
    pub(super) fn set_slot_limiter(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        match self
            .mixer_slot(owner, slot_id)
            .map(|slot| slot.params.limiter)
        {
            // 槽还在、值确实要变，才值得压一步撤销。
            Some(current) if current != on => {}
            _ => return,
        }
        self.push_undo();
        let slot = match owner {
            SlotOwner::Track(id) => self
                .project
                .track_mut(id)
                .and_then(|track| track.effects.iter_mut().find(|slot| slot.id == slot_id)),
            SlotOwner::Master => self
                .project
                .master_mut()
                .effects
                .iter_mut()
                .find(|slot| slot.id == slot_id),
        };
        if let Some(slot) = slot {
            slot.params.limiter = on;
        }
        self.sync_project();
        cx.notify();
    }

    /// 侧链检测源。`None` 是「用自己检测」。
    pub(in crate::ui::player_view) fn set_slot_sidechain(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        target: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let SlotOwner::Track(track_id) = owner else {
            return;
        };
        if let Some(target) = target
            && !self.can_route_to_sidechain(track_id, target, slot_id)
        {
            self.daw_notice = Some(("这条侧链会绕成环，没有接上".into(), Instant::now()));
            cx.notify();
            return;
        }
        let current = self
            .mixer_slot(owner, slot_id)
            .map(|slot| slot.params.sidechain);
        if current == Some(target) || current.is_none() && target.is_none() {
            return;
        }
        self.push_undo();
        if let Some(slot) = self
            .project
            .track_mut(track_id)
            .and_then(|track| track.effects.iter_mut().find(|slot| slot.id == slot_id))
        {
            slot.params.sidechain = target;
        }
        self.sync_project();
        cx.notify();
    }
}
