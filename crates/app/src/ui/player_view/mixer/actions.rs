//! 混音器上的动作：开关面板、推子拖动、增删 / 排序效果槽、主总线开关。
//!
//! 从 `mixer` 拆出来：那边留着布局常量、共享类型与渲染，这里只改状态并同步给引擎。

use std::time::Instant;

use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN};
use ngy_daw::project::{EffectKind, EffectSlot, MASTER_OWNER, MAX_GAIN_DB, MIN_GAIN_DB};

use super::super::view::PlayerView;
use super::{
    MASTER_SLOT, MixerParam, SlotOwner, create_mixer_sliders, event_value, push_slider_value,
};

impl PlayerView {
    /// 展开 / 收起混音器。展开时补齐推子实体，否则通道条上会缺一截。
    ///
    /// 这里不主动开输出设备：混音器只在时间线里出现，进时间线时引擎已经建好了。
    pub(in crate::ui::player_view) fn toggle_mixer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
    pub(in crate::ui::player_view) fn sync_mixer_sliders(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
    pub(in crate::ui::player_view) fn apply_mixer_param(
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
    pub(in crate::ui::player_view) fn push_mixer_slider(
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
    pub(in crate::ui::player_view) fn add_mixer_bus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(in crate::ui::player_view) fn mixer_slot(
        &self,
        owner: SlotOwner,
        slot_id: u64,
    ) -> Option<&EffectSlot> {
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

    pub(in crate::ui::player_view) fn add_mixer_effect(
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
    pub(in crate::ui::player_view) fn remove_mixer_effect(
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
    pub(in crate::ui::player_view) fn move_mixer_effect(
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
    pub(in crate::ui::player_view) fn set_mixer_effect_enabled(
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

    pub(in crate::ui::player_view) fn set_master_soft_limit(
        &mut self,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        if self.project.master.soft_limit == on {
            return;
        }
        self.push_undo();
        self.project.master_mut().soft_limit = on;
        self.sync_project();
        cx.notify();
    }
}
