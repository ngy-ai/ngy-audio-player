//! 插件参数面板：滑块行、曲线入口，以及拖动 / 松手后的落工程。
//!
//! 与内置效果参数（`params.rs`）共用同一套规则：拖动只写快照，松手才落工程；
//! 名字、范围、当前值全部来自工程里存的参数表，面板不回头问插件——实例只活在
//! 混音线程。拆成单独文件是因为插件参数的控件是运行期枚举出来的，和内置效果的
//! 编译期字段表不是一类东西，混在一个文件里两边都不好读。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::automation::effect;
use ngy_daw::project::EffectSlot;

use super::super::view::PlayerView;
use super::params::SlotParamsPanel;
use super::{SlotOwner, slider_number};

/// 插件参数在「正在拖的是哪个参数」里的编号偏移。
///
/// 内置参数的编号最大二十几，插件参数从 0 起，不偏移就会和内置编号撞上，
/// 拖动开始时判断「是不是同一个参数」会误判。
const PLUGIN_DRAG_BASE: u32 = 0x1_0000;

/// 一个插件参数的滑块。范围和名字都来自工程里存的参数表（枚举结果）。
pub(super) struct PluginFieldSlider {
    /// 插件自己的稳定 id，自动化曲线按它命名（`clap:<id>`）。
    param_id: u32,
    label: String,
    stepped: bool,
    automatable: bool,
    state: Entity<SliderState>,
}

/// 按参数表建一排滑块，并接上「拖动写快照 / 松手落工程」。
pub(super) fn build(
    view: WeakEntity<PlayerView>,
    owner: SlotOwner,
    slot: &EffectSlot,
    cx: &mut Context<SlotParamsPanel>,
) -> Vec<PluginFieldSlider> {
    let slot_id = slot.id;
    let mut fields = Vec::with_capacity(slot.plugin_params.len());
    for (index, param) in slot.plugin_params.iter().enumerate() {
        let (min, max) = (param.min, param.max);
        // 步进参数按 1 走；连续参数把整段范围切成 200 档，够细也不至于拖不动。
        let step = if param.stepped {
            1.0
        } else {
            ((max - min) / 200.0).max(f32::EPSILON)
        };
        let initial = param.clamp(param.value);
        let state = cx.new(move |_| {
            SliderState::new()
                .min(min)
                .max(max)
                .step(step)
                .default_value(initial)
        });
        let index = index as u32;
        let view_for_slider = view.clone();
        cx.subscribe(&state, move |_, _, event: &SliderEvent, cx| {
            let released = matches!(event, SliderEvent::Release(_));
            let value = match event {
                SliderEvent::Change(value) | SliderEvent::Release(value) => slider_number(value),
            };
            let Some(value) = value else {
                return;
            };
            let Some(view) = view_for_slider.upgrade() else {
                return;
            };
            view.update(cx, |this, cx| {
                this.apply_plugin_slot_param(owner, slot_id, index, value, released, cx)
            });
        })
        .detach();
        fields.push(PluginFieldSlider {
            param_id: param.id,
            label: param.label(),
            stepped: param.stepped,
            automatable: param.automatable,
            state,
        });
    }
    fields
}

/// 参数的一行：名字、当前值、滑块，能自动化的再给一个「曲线」入口。
pub(super) fn row(
    entry: &PluginFieldSlider,
    view: WeakEntity<PlayerView>,
    owner: SlotOwner,
    slot_id: u64,
    cx: &mut Context<SlotParamsPanel>,
) -> AnyElement {
    let value = slider_number(&entry.state.read(cx).value()).unwrap_or_default();
    let text = if entry.stepped {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    };
    let primary = cx.theme().primary;
    let automatable = entry.automatable;
    // 曲线名字用插件自己的 id（`clap:<id>`），与建曲线时存进工程的那个名字一致。
    let param = effect::plugin_param(entry.param_id);
    let mut trailing = h_flex().gap_1().items_center().child(
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(text),
    );
    // 曲线在回放时，滑块停在手动值上，真正在走的那个数补在右边。
    if automatable
        && let Some(auto) = view.upgrade().and_then(|view| {
            view.read(cx)
                .automation_playing_value(owner.owner_id(), slot_id, &param)
        })
    {
        let auto = if entry.stepped {
            format!("{auto:.0}")
        } else {
            format!("{auto:.2}")
        };
        trailing = trailing.child(
            div()
                .text_xs()
                .text_color(primary)
                .child(format!("自动 {auto}")),
        );
    }
    // 主总线的插件参数与轨道走同一个入口。
    if automatable {
        let view_for_button = view.clone();
        trailing = trailing.child(
            Button::new(format!("daw-plugin-auto:{slot_id}:{}", entry.param_id))
                .small()
                .compact()
                .ghost()
                .label("曲线")
                .tooltip("给这个插件参数建一条自动化曲线")
                .on_click(cx.listener(move |_, _, _, cx| {
                    let _ = view_for_button.update(cx, |view, cx| {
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
                .child(div().text_xs().child(entry.label.clone()))
                .child(trailing),
        )
        .child(Slider::new(&entry.state))
        .into_any_element()
}

impl PlayerView {
    /// 插件参数的一帧。规则与内置参数完全一致：拖动只写快照，松手才落工程。
    ///
    /// `index` 是该槽参数表里的下标；曲线名字用插件自己的 id（`clap:<id>`），
    /// 换插件版本、参数顺序变了曲线也不会指到别的参数上。
    pub(super) fn apply_plugin_slot_param(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        index: u32,
        value: f32,
        released: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(engine) = &self.daw {
            match owner {
                SlotOwner::Track(id) => engine.set_plugin_param(id, slot_id, index, value),
                SlotOwner::Master => engine.set_master_plugin_param(slot_id, index, value),
            }
        }

        // 拖动开始：这次要不要录自动化，决定撤销快照由谁来压（与内置参数同一套）。
        let drag_id = PLUGIN_DRAG_BASE + index;
        if !released
            && self
                .slot_param_drag
                .is_none_or(|drag| drag.0 != slot_id || drag.1 != drag_id)
        {
            let owner_id = owner.owner_id();
            let lane = self
                .mixer_slot(owner, slot_id)
                .and_then(|slot| slot.plugin_params.get(index as usize))
                .map(|param| effect::plugin_param(param.id))
                .and_then(|param| self.automation_record_lane_slot(owner_id, slot_id, &param));
            self.slot_param_drag = Some((slot_id, drag_id, lane.is_some()));
            if let Some(lane) = lane {
                self.begin_automation_write(lane, false);
            }
        }

        if !released {
            return;
        }
        let recorded = self.slot_param_drag.take().is_some_and(|drag| drag.2);
        self.end_manual_write(cx);

        // 松手才落进工程：值没变就不脏化工程、不压撤销。
        let unchanged = self.mixer_slot(owner, slot_id).is_none_or(|slot| {
            slot.plugin_params.get(index as usize).is_none_or(|param| {
                (param.clamp(value) - param.clamp(param.value)).abs() < f32::EPSILON
            })
        });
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
        if let Some(param) = slot.and_then(|slot| slot.plugin_params.get_mut(index as usize)) {
            param.value = param.clamp(value);
        }
        self.sync_project();
        cx.notify();
    }
}
