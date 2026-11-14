//! 混音器面板：把整条信号链摊成一排通道条。
//!
//! 一条通道条从上到下是：输入 / 路由 → 插入槽 → 发送 → 推子 → 声像 →
//! 表头（M / S）→ 输出目标，与信号实际的流向一致。总线轨与音频轨共用同一套
//! 控件，只在底色和角标上区分，不做两套界面。
//!
//! 连续量的分工沿用引擎那一侧：拖动只写参数快照，混音线程下一块就跟上，
//! 既不重建混音器也不排自动保存；松手才把最终值落进工程并发一次 `SetProject`。
//! 结构变化（增删 / 重排效果槽、改路由、增删发送）一律整份工程下发。
//!
//! 自动化在回放时，控件**不**跟着曲线动（拖动它仍然是手动编辑）：真正在走的
//! 那个值由混音线程回读上来，显示在推子下面或参数数值右侧的一行小字里，
//! 见 `auto_values`。

mod auto_values;
mod bus;
mod meter;
mod monitor;
mod param_field;
mod params;
mod plugin_params;
mod routing;
mod strip;

pub(super) use meter::MeterDisplay;

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN};
use ngy_daw::project::{EffectKind, EffectSlot, MASTER_OWNER, MAX_GAIN_DB, MIN_GAIN_DB};

use super::view::PlayerView;

/// 一条通道条的宽度。比时间线的轨道头窄一截：混音器要一屏看到尽量多的轨。
pub(super) const STRIP_WIDTH: f32 = 112.0;
/// 通道条之间的间距。
pub(super) const STRIP_GAP: f32 = 6.0;
/// 插入槽 / 发送行的行高。
pub(super) const ROW_HEIGHT: f32 = 17.0;
/// 竖直推子的高度。
pub(super) const FADER_HEIGHT: f32 = 72.0;
/// 同一个列表里两行之间的间距。比通道条之间的间距紧一档。
pub(super) const ROW_GAP: f32 = 2.0;
/// 面板高度。固定成这个值：再矮放不下推子加三四个插入槽，再高就把时间线挤没了。
const MIXER_HEIGHT: f32 = 380.0;
/// 主总线在拖动状态里的键。轨道 id 从 1 起发号，0 空着。
const MASTER_SLOT: u64 = 0;

/// 混音器里一个可编辑的对象：普通轨道，或固定存在的主总线。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotOwner {
    Track(u64),
    Master,
}

impl SlotOwner {
    /// 界面上用来做元素 id 的键。主总线独占 0，撞不到真实轨道。
    fn key(self) -> u64 {
        match self {
            Self::Track(id) => id,
            Self::Master => MASTER_SLOT,
        }
    }

    /// 参数定位里的 owner id。主总线用哨兵，自动化曲线与参数快照都认它。
    pub(in crate::ui::player_view) fn owner_id(self) -> u64 {
        match self {
            Self::Track(id) => id,
            Self::Master => MASTER_OWNER,
        }
    }
}

/// 混音器里一条通道的推子 / 声像控件。
///
/// 和轨道头的 `TrackSliders` 分开建：两处同时可见，共用一个 `Entity` 会让
/// 滑块的悬停 / 拖动状态互相干扰，滚动时也会抢同一个元素 id。
pub(super) struct MixerSliders {
    pub(super) gain: Entity<SliderState>,
    pub(super) pan: Entity<SliderState>,
}

/// 正在拖的混音器控件属于哪个参数。只用于「一次拖动压一步撤销」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MixerParam {
    Gain,
    Pan,
}

pub(super) fn slider_number(value: &SliderValue) -> Option<f32> {
    match value {
        SliderValue::Single(value) => Some(*value),
        // 范围滑块用不上，直接忽略。
        SliderValue::Range(_, _) => None,
    }
}

fn event_value(event: &SliderEvent) -> Option<f32> {
    match event {
        SliderEvent::Change(value) | SliderEvent::Release(value) => slider_number(value),
    }
}

/// 通道条上的菜单项：直接在本视图上执行动作，不经过 `MenuAction`。
///
/// 这些动作都带轨道 / 槽的 id，塞进 `MenuAction` 只会把那个「全局动作」枚举
/// 撑成一张表，而它们本来就只有混音器里用得到。
pub(super) fn mixer_menu_item(
    view: &WeakEntity<PlayerView>,
    label: impl Into<SharedString>,
    checked: bool,
    action: impl Fn(&mut PlayerView, &mut Window, &mut Context<PlayerView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label)
        .checked(checked)
        .on_click(move |_, window, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| action(this, window, cx));
            }
        })
}

/// 值真的变了才写，免得每次重绘都触发一次滑块通知。
fn push_slider_value(
    state: &Entity<SliderState>,
    value: f32,
    window: &mut Window,
    cx: &mut Context<PlayerView>,
) {
    if slider_number(&state.read(cx).value()) == Some(value) {
        return;
    }
    state.update(cx, |state, cx| state.set_value(value, window, cx));
}

/// 造一条通道的推子与声像，并把拖动语义装好。
fn create_mixer_sliders(
    track_id: u64,
    gain_db: f32,
    pan: f32,
    window: &mut Window,
    cx: &mut Context<PlayerView>,
) -> MixerSliders {
    let gain = cx.new(|_| {
        SliderState::new()
            .min(MIN_GAIN_DB)
            .max(MAX_GAIN_DB)
            .step(0.5)
            .default_value(gain_db)
    });
    // 声像的步进比增益细：中间那一段最容易听出偏差。
    let pan_state = cx.new(|_| {
        SliderState::new()
            .min(-1.0)
            .max(1.0)
            .step(0.01)
            .default_value(pan)
    });

    cx.subscribe_in(
        &gain,
        window,
        move |this, _, event: &SliderEvent, window, cx| {
            let released = matches!(event, SliderEvent::Release(_));
            let Some(value) = event_value(event) else {
                return;
            };
            this.apply_mixer_param(track_id, MixerParam::Gain, value, released, window, cx);
        },
    )
    .detach();

    cx.subscribe_in(
        &pan_state,
        window,
        move |this, _, event: &SliderEvent, window, cx| {
            let released = matches!(event, SliderEvent::Release(_));
            let Some(value) = event_value(event) else {
                return;
            };
            this.apply_mixer_param(track_id, MixerParam::Pan, value, released, window, cx);
        },
    )
    .detach();

    MixerSliders {
        gain,
        pan: pan_state,
    }
}

impl PlayerView {
    /// 展开 / 收起混音器。展开时补齐推子实体，否则通道条上会缺一截。
    ///
    /// 这里不主动开输出设备：混音器只在时间线里出现，进时间线时引擎已经建好了。
    pub(super) fn toggle_mixer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mixer_open = !self.mixer_open;
        self.mixer_drag = None;
        self.slot_param_drag = None;
        if self.mixer_open {
            self.sync_mixer_sliders(window, cx);
        } else {
            // 收发室没人看了：留着上一次的读数，重新展开会先闪一下旧值。
            self.mixer_auto.clear();
        }
        cx.notify();
    }

    /// 补齐 / 清理混音器的控件实体，并把工程里的值写回。
    ///
    /// 撤销、打开工程、恢复副本都会整份换掉工程，滑块必须跟着走；
    /// 只在「缺了才建」的路径上补是不够的。
    pub(super) fn sync_mixer_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alive: Vec<u64> = self.project.tracks.iter().map(|track| track.id).collect();
        self.mixer_sliders.retain(|id, _| alive.contains(id));

        let missing: Vec<(u64, f32, f32)> = self
            .project
            .tracks
            .iter()
            .filter(|track| !self.mixer_sliders.contains_key(&track.id))
            .map(|track| (track.id, track.gain_db, track.pan))
            .collect();

        for (track_id, gain_db, pan) in missing {
            let sliders = create_mixer_sliders(track_id, gain_db, pan, window, cx);
            self.mixer_sliders.insert(track_id, sliders);
        }

        for track in &self.project.tracks {
            let Some(sliders) = self.mixer_sliders.get(&track.id) else {
                continue;
            };
            push_slider_value(&sliders.gain, track.gain_db, window, cx);
            push_slider_value(&sliders.pan, track.pan, window, cx);
        }

        let master_gain = self.project.master.gain_db;
        match self.mixer_master_gain.clone() {
            Some(state) => push_slider_value(&state, master_gain, window, cx),
            None => {
                let state = cx.new(|_| {
                    SliderState::new()
                        .min(MIN_GAIN_DB)
                        .max(MAX_GAIN_DB)
                        .step(0.5)
                        .default_value(master_gain)
                });
                cx.subscribe_in(&state, window, |this, _, event: &SliderEvent, _, cx| {
                    let released = matches!(event, SliderEvent::Release(_));
                    let Some(value) = event_value(event) else {
                        return;
                    };
                    this.apply_master_gain(value, released, cx);
                })
                .detach();
                self.mixer_master_gain = Some(state);
            }
        }
    }

    /// 推子 / 声像的一帧。`released` 为假时只写参数快照。
    pub(super) fn apply_mixer_param(
        &mut self,
        track_id: u64,
        param: MixerParam,
        value: f32,
        released: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = match param {
            MixerParam::Gain => value.clamp(MIN_GAIN_DB, MAX_GAIN_DB),
            MixerParam::Pan => value.clamp(-1.0, 1.0),
        };
        if self.project.track(track_id).is_none() {
            self.mixer_drag = None;
            self.slot_param_drag = None;
            return;
        }

        // 混音线程：拖动的每一帧只改快照，不重建混音器、不重开解码器。
        if let Some(engine) = &self.daw {
            match param {
                MixerParam::Gain => engine.set_track_gain(track_id, value),
                MixerParam::Pan => engine.set_track_pan(track_id, value),
            }
        }

        // 一次拖动只压一步撤销。此时工程还没被改动，快照抓到的就是拖动前的值；
        // 要录自动化时改由录制自己压一份，它能覆盖整段动作。
        if !released && self.mixer_drag != Some((track_id, param)) {
            self.mixer_drag = Some((track_id, param));
            let lane = match param {
                MixerParam::Gain => self.automation_record_lane(track_id, PARAM_GAIN),
                MixerParam::Pan => self.automation_record_lane(track_id, PARAM_PAN),
            };
            match lane {
                Some(lane) => self.begin_automation_write(lane, false),
                None => self.push_undo(),
            }
        }

        if released {
            self.mixer_drag = None;
            self.slot_param_drag = None;
            self.end_manual_write(cx);
            // 松手才落进工程：自动保存、撤销栈、重开工程都以这里为准。
            if let Some(track) = self.project.track_mut(track_id) {
                match param {
                    MixerParam::Gain => track.gain_db = value,
                    MixerParam::Pan => track.pan = value,
                }
            }
            self.sync_project();
        }

        // 时间线轨道头读的是同一份值，拖动期间也要跟着动，不然松手会跳。
        self.push_track_slider(track_id, param, value, window, cx);
        cx.notify();
    }

    /// 主推子。和轨道推子一样：拖动只写快照，松手才换工程值。
    fn apply_master_gain(&mut self, value: f32, released: bool, cx: &mut Context<Self>) {
        let value = value.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        if let Some(engine) = &self.daw {
            engine.set_master_gain(value);
        }
        if !released && self.mixer_drag != Some((MASTER_SLOT, MixerParam::Gain)) {
            self.mixer_drag = Some((MASTER_SLOT, MixerParam::Gain));
            // 主推子也能录：曲线存在且是触摸 / 写入时，撤销快照交给录制压，
            // 它能覆盖整段动作。主总线不是轨道，定位用哨兵 owner。
            match self.automation_record_lane(MASTER_OWNER, PARAM_GAIN) {
                Some(lane) => self.begin_automation_write(lane, false),
                None => self.push_undo(),
            }
        }
        if released {
            self.mixer_drag = None;
            self.slot_param_drag = None;
            self.project.master_mut().gain_db = value;
            self.sync_project();
        }
        cx.notify();
    }

    /// 把混音器里的值写回时间线的轨道头推子。
    fn push_track_slider(
        &self,
        track_id: u64,
        param: MixerParam,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sliders) = self.track_sliders.get(&track_id) else {
            return;
        };
        let state = match param {
            MixerParam::Gain => &sliders.gain,
            MixerParam::Pan => &sliders.pan,
        };
        push_slider_value(state, value, window, cx);
    }

    /// 反过来：时间线的推子改动时同步混音器，两边不会各说各话。
    pub(super) fn push_mixer_slider(
        &self,
        track_id: u64,
        param: MixerParam,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sliders) = self.mixer_sliders.get(&track_id) else {
            return;
        };
        let state = match param {
            MixerParam::Gain => &sliders.gain,
            MixerParam::Pan => &sliders.pan,
        };
        push_slider_value(state, value, window, cx);
    }

    /// 加一条总线轨。混音器里没有轨就无处可路由，所以入口放在面板标题栏。
    pub(super) fn add_mixer_bus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_undo();
        let count = self
            .project
            .tracks
            .iter()
            .filter(|track| track.is_bus())
            .count()
            + 1;
        self.project.add_bus(format!("总线 {count}"));
        self.sync_project();
        // 新轨要有自己的推子，否则通道条上会缺一截。
        self.sync_track_sliders(window, cx);
        self.daw_notice = Some((format!("已添加总线 {count}"), Instant::now()));
        cx.notify();
    }

    pub(super) fn mixer_slot(&self, owner: SlotOwner, slot_id: u64) -> Option<&EffectSlot> {
        match owner {
            SlotOwner::Track(id) => self
                .project
                .track(id)?
                .effects
                .iter()
                .find(|slot| slot.id == slot_id),
            SlotOwner::Master => self
                .project
                .master
                .effects
                .iter()
                .find(|slot| slot.id == slot_id),
        }
    }

    pub(super) fn add_mixer_effect(
        &mut self,
        owner: SlotOwner,
        kind: EffectKind,
        cx: &mut Context<Self>,
    ) {
        let exists = match owner {
            SlotOwner::Track(id) => self.project.track(id).is_some(),
            SlotOwner::Master => true,
        };
        if !exists {
            return;
        }
        self.push_undo();
        let label = kind.label().to_string();
        // 加槽是结构变化：整份下发，允许混音器重建这一轨的链。
        match owner {
            SlotOwner::Track(id) => {
                self.project.add_effect(id, kind);
            }
            SlotOwner::Master => {
                self.project.add_master_effect(kind);
            }
        }
        self.sync_project();
        self.daw_notice = Some((format!("已添加效果：{label}"), Instant::now()));
        cx.notify();
    }

    /// 删槽。顺带清掉指向它的自动化曲线，否则下次加载会被校验拦下。
    pub(super) fn remove_mixer_effect(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        cx: &mut Context<Self>,
    ) {
        if self.mixer_slot(owner, slot_id).is_none() {
            return;
        }
        self.push_undo();
        let cleared = match owner {
            SlotOwner::Track(id) => self.project.remove_effect(id, slot_id).unwrap_or(0),
            SlotOwner::Master => {
                let before = self.project.master.effects.len();
                self.project
                    .master_mut()
                    .effects
                    .retain(|slot| slot.id != slot_id);
                before - self.project.master.effects.len()
            }
        };
        self.sync_project();
        let text = if cleared > 0 {
            format!("已删除效果槽，并清掉 {cleared} 条自动化曲线")
        } else {
            "已删除效果槽".to_string()
        };
        self.daw_notice = Some((text, Instant::now()));
        cx.notify();
    }

    /// 上下挪一个槽。`delta` 是 -1 / +1；到头就什么也不做。
    pub(super) fn move_mixer_effect(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        delta: i32,
        cx: &mut Context<Self>,
    ) {
        let slots = match owner {
            SlotOwner::Track(id) => self.project.track(id).map(|track| &track.effects),
            SlotOwner::Master => Some(&self.project.master.effects),
        };
        let Some(slots) = slots else {
            return;
        };
        let Some(index) = slots.iter().position(|slot| slot.id == slot_id) else {
            return;
        };
        let target = index as i32 + delta;
        if target < 0 || target as usize >= slots.len() {
            return;
        }
        self.push_undo();
        let target = target as usize;
        let slots = match owner {
            SlotOwner::Track(id) => self.project.track_mut(id).map(|track| &mut track.effects),
            SlotOwner::Master => Some(&mut self.project.master_mut().effects),
        };
        if let Some(slots) = slots {
            let slot = slots.remove(index);
            slots.insert(target, slot);
        }
        self.sync_project();
        cx.notify();
    }

    /// 旁通 / 启用一个槽。开关算结构变化，但混音器是就地更新，不会重开解码器。
    pub(super) fn set_mixer_effect_enabled(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        match self.mixer_slot(owner, slot_id) {
            Some(slot) if slot.enabled != enabled => {}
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
            slot.enabled = enabled;
        }
        self.sync_project();
        cx.notify();
    }

    pub(super) fn set_master_soft_limit(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.project.master.soft_limit == on {
            return;
        }
        self.push_undo();
        self.project.master_mut().soft_limit = on;
        self.sync_project();
        cx.notify();
    }

    /// 面板本体：标题栏 + 一排可横向滚动的通道条 + 右侧固定的主总线。
    pub(super) fn render_mixer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let background = theme.background;
        let muted_foreground = theme.muted_foreground;

        let mut strips = h_flex().items_start().gap(px(STRIP_GAP));
        for track in &self.project.tracks {
            strips = strips.child(self.render_mixer_strip(track, cx));
        }
        if self.project.tracks.is_empty() {
            strips = strips.child(
                div()
                    .w(px(STRIP_WIDTH * 2.0))
                    .px_2()
                    .py_3()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child("还没有轨道：先在时间线上添加轨道，或加一条总线。"),
            );
        }
        // 宽度按条数算死：条数多了就横向滚动，不做多页。
        let width = self.project.tracks.len().max(1) as f32 * (STRIP_WIDTH + STRIP_GAP);

        let bus_count = self
            .project
            .tracks
            .iter()
            .filter(|track| track.is_bus())
            .count();

        v_flex()
            .id("daw-mixer")
            .test_support()
            .flex_none()
            .h(px(MIXER_HEIGHT))
            .w_full()
            .border_t_1()
            .border_color(border)
            .bg(background)
            .child(self.render_mixer_header(bus_count, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(
                        div()
                            .id("daw-mixer-scroll")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.mixer_scroll)
                            .child(strips.w(px(width)).flex_none().h_full()),
                    )
                    // 主总线固定在右侧，不跟着通道条横向滚动。
                    .child(
                        v_flex()
                            .flex_none()
                            .h_full()
                            .pl(px(STRIP_GAP))
                            .border_l_1()
                            .border_color(border)
                            .child(self.render_master_strip(cx)),
                    ),
            )
            .into_any_element()
    }

    fn render_mixer_header(&self, bus_count: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .h(px(30.0))
            .px_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_sm().child("混音器"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} 轨 · {bus_count} 总线",
                        self.project.tracks.len()
                    )),
            )
            .child(div().flex_1())
            .child(self.render_mixer_monitor(cx))
            .child(
                // 表接推子前还是后：推子前看素材，推子后看真正送出去的电平。
                Button::new("daw-mixer-meter-tap")
                    .small()
                    .compact()
                    .ghost()
                    .label(if self.mixer_meter.pre_fader() {
                        "表：推子前"
                    } else {
                        "表：推子后"
                    })
                    .tooltip("电平表接推子前还是推子后；点通道条上的红点清零削波")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mixer_meter_tap(cx))),
            )
            .child(
                Button::new("daw-mixer-add-bus")
                    .small()
                    .compact()
                    .ghost()
                    .label("＋总线")
                    .tooltip("加一条总线轨，用来编组或做辅助效果")
                    .on_click(cx.listener(|this, _, window, cx| this.add_mixer_bus(window, cx))),
            )
            .child(
                Button::new("daw-mixer-close")
                    .small()
                    .compact()
                    .ghost()
                    .label("关闭")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_mixer(window, cx))),
            )
            .into_any_element()
    }
}
