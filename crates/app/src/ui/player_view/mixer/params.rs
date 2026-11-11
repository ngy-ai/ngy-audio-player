//! 效果槽参数对话框：一个槽一页。
//!
//! 滑动只写参数快照，松手才落进工程：和混音器上的推子同一条规则。
//! 参数编号直接复用引擎里的 `effect_param` 常量，两边不会各写一份魔数。

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_audio_engine::dsp::{EQ_BANDS, EQ_FREQUENCIES, EQ_RANGE_DB};
use ngy_daw::engine::effect_param;
use ngy_daw::project::{EffectKind, EffectParams, EffectSlot};

use super::super::view::PlayerView;
use super::plugin_params::PluginFieldSlider;
use super::{SlotOwner, mixer_menu_item, slider_number};

/// 一个可调的标量参数。限幅开关与侧链不走这里：前者是布尔量，后者是对象引用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParamField {
    EqBand(usize),
    Threshold,
    Ratio,
    Attack,
    Release,
    Makeup,
    GateThreshold,
    GateRange,
    GateAttack,
    GateRelease,
    Gain,
}

impl ParamField {
    fn for_kind(kind: &EffectKind) -> Vec<Self> {
        match kind {
            EffectKind::Eq => (0..EQ_BANDS).map(Self::EqBand).collect(),
            EffectKind::Compressor => vec![
                Self::Threshold,
                Self::Ratio,
                Self::Attack,
                Self::Release,
                Self::Makeup,
            ],
            EffectKind::Gate => vec![
                Self::GateThreshold,
                Self::GateRange,
                Self::GateAttack,
                Self::GateRelease,
            ],
            EffectKind::Gain => vec![Self::Gain],
            // 插件槽的参数是运行期从插件里枚举出来的，不在这份内置参数表里。
            EffectKind::Plugin(_) => Vec::new(),
        }
    }

    /// 参数编号，与混音器 `SlotStream::set_param` 用的是同一套常量。
    fn param_id(self) -> u32 {
        match self {
            Self::EqBand(band) => effect_param::EQ_BAND_BASE + band as u32,
            Self::Threshold => effect_param::THRESHOLD,
            Self::Ratio => effect_param::RATIO,
            Self::Attack => effect_param::ATTACK,
            Self::Release => effect_param::RELEASE,
            Self::Makeup => effect_param::MAKEUP,
            Self::GateThreshold => effect_param::GATE_THRESHOLD,
            Self::GateRange => effect_param::GATE_RANGE,
            Self::GateAttack => effect_param::GATE_ATTACK,
            Self::GateRelease => effect_param::GATE_RELEASE,
            Self::Gain => effect_param::GAIN,
        }
    }

    /// 自动化里的参数名，与 `ngy_daw::automation::effect` 是同一套字符串。
    ///
    /// 工程文件里存名字，混音线程求值时换成编号；两边的映射只在 daw 里维护一份。
    fn automation_id(self) -> String {
        use ngy_daw::automation::effect;
        match self {
            Self::EqBand(band) => effect::eq_band(band),
            Self::Threshold => effect::THRESHOLD.into(),
            Self::Ratio => effect::RATIO.into(),
            Self::Attack => effect::ATTACK.into(),
            Self::Release => effect::RELEASE.into(),
            Self::Makeup => effect::MAKEUP.into(),
            Self::GateThreshold => effect::GATE_THRESHOLD.into(),
            Self::GateRange => effect::GATE_RANGE.into(),
            Self::GateAttack => effect::GATE_ATTACK.into(),
            Self::GateRelease => effect::GATE_RELEASE.into(),
            Self::Gain => effect::GAIN.into(),
        }
    }

    /// `(最小, 最大, 步进)`，与 `dsp` 里的参数范围保持一致。
    fn range(self) -> (f32, f32, f32) {
        match self {
            Self::EqBand(_) => (-EQ_RANGE_DB, EQ_RANGE_DB, 0.1),
            Self::Threshold => (-60.0, 0.0, 0.5),
            Self::Ratio => (1.0, 20.0, 0.1),
            Self::Attack => (0.1, 200.0, 0.1),
            Self::Release => (5.0, 2_000.0, 1.0),
            Self::Makeup => (0.0, 24.0, 0.5),
            Self::GateThreshold => (-80.0, 0.0, 1.0),
            Self::GateRange => (0.0, 60.0, 1.0),
            Self::GateAttack => (0.1, 100.0, 0.1),
            Self::GateRelease => (5.0, 2_000.0, 1.0),
            Self::Gain => (-24.0, 24.0, 0.5),
        }
    }

    fn label(self) -> String {
        match self {
            Self::EqBand(band) => {
                frequency_label(EQ_FREQUENCIES.get(band).copied().unwrap_or_default())
            }
            Self::Threshold => "起控电平".into(),
            Self::Ratio => "压缩比".into(),
            Self::Attack => "起音".into(),
            Self::Release => "释放".into(),
            Self::Makeup => "补偿增益".into(),
            Self::GateThreshold => "门限".into(),
            Self::GateRange => "衰减量".into(),
            Self::GateAttack => "起音".into(),
            Self::GateRelease => "释放".into(),
            Self::Gain => "增益".into(),
        }
    }

    fn format(self, value: f32) -> String {
        match self {
            Self::EqBand(_) | Self::Gain => format!("{value:+.1} dB"),
            Self::Ratio => format!("{value:.1} : 1"),
            Self::Threshold | Self::Makeup | Self::GateThreshold | Self::GateRange => {
                format!("{value:+.1} dB")
            }
            Self::Attack | Self::Release | Self::GateAttack | Self::GateRelease => {
                format!("{value:.0} ms")
            }
        }
    }

    fn value(self, params: &EffectParams) -> f32 {
        match self {
            Self::EqBand(band) => params.eq.get(band).copied().unwrap_or_default(),
            Self::Threshold => params.threshold_db,
            Self::Ratio => params.ratio,
            Self::Attack => params.attack_ms,
            Self::Release => params.release_ms,
            Self::Makeup => params.makeup_db,
            Self::GateThreshold => params.gate_threshold_db,
            Self::GateRange => params.gate_range_db,
            Self::GateAttack => params.gate_attack_ms,
            Self::GateRelease => params.gate_release_ms,
            Self::Gain => params.gain_db,
        }
    }

    fn apply(self, params: &mut EffectParams, value: f32) {
        match self {
            Self::EqBand(band) => {
                if let Some(gain) = params.eq.get_mut(band) {
                    *gain = value;
                }
            }
            Self::Threshold => params.threshold_db = value,
            Self::Ratio => params.ratio = value,
            Self::Attack => params.attack_ms = value,
            Self::Release => params.release_ms = value,
            Self::Makeup => params.makeup_db = value,
            Self::GateThreshold => params.gate_threshold_db = value,
            Self::GateRange => params.gate_range_db = value,
            Self::GateAttack => params.gate_attack_ms = value,
            Self::GateRelease => params.gate_release_ms = value,
            Self::Gain => params.gain_db = value,
        }
    }
}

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
        let mut trailing = h_flex().gap_1().items_center().child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(field.format(value)),
        );
        // 主总线还没有自己的子轨道（曲线无处可画），先不给入口。
        if matches!(owner, SlotOwner::Track(_)) {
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
        }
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

fn frequency_label(frequency: f32) -> String {
    if frequency >= 1_000.0 {
        format!("{:.0}k", frequency / 1_000.0)
    } else {
        format!("{frequency:.0}")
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
            let lane = match owner {
                SlotOwner::Track(id) => {
                    self.automation_record_lane_slot(id, slot_id, &field.automation_id())
                }
                // 主总线没有自己的子轨道，连曲线都建不出来。
                SlotOwner::Master => None,
            };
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
