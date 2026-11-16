//! 插入链与发送：轨道的效果槽、主总线的效果槽。
//!
//! 槽的增删属于结构变化（混音器要重建），参数调节走参数快照，两回事。
//! 删槽时顺手清掉指向它的自动化轨：槽没了曲线就没有可求值的对象，留着它
//! 下次加载会被 `validate` 拦下，用户再打开工程就成了一份「坏文件」。

use super::Project;
use crate::project::{EffectKind, EffectSlot, MasterBus, Send};

impl Project {
    /// 往轨道插入链末尾加一个效果槽。
    pub fn add_effect(&mut self, track_id: u64, kind: EffectKind) -> Option<u64> {
        if !self.tracks.iter().any(|track| track.id == track_id) {
            return None;
        }
        let id = self.take_id();
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        track.effects.push(EffectSlot::new(id, kind));
        Some(id)
    }

    /// 删掉轨道上的一个效果槽，并清掉指向它的自动化轨。
    ///
    /// 返回被一并清掉的自动化轨条数，界面要据此提示，不能默默少东西。
    pub fn remove_effect(&mut self, track_id: u64, slot_id: u64) -> Option<usize> {
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        let index = track.effects.iter().position(|slot| slot.id == slot_id)?;
        track.effects.remove(index);

        let before = self.automation.len();
        // `slot_id` 为 0 的是轨道级参数，不该被这条规则波及。
        self.automation
            .retain(|lane| lane.target.owner_id != track_id || lane.target.slot_id != slot_id);
        Some(before - self.automation.len())
    }

    /// 给轨道加一条发送。
    pub fn add_send(
        &mut self,
        track_id: u64,
        target: u64,
        gain_db: Option<f32>,
        pre_fader: bool,
    ) -> Option<u64> {
        if !self.tracks.iter().any(|track| track.id == track_id) {
            return None;
        }
        let id = self.take_id();
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        track.sends.push(Send::new(id, target, gain_db, pre_fader));
        Some(id)
    }

    /// 往主总线的插入链末尾加一个效果槽。
    pub fn add_master_effect(&mut self, kind: EffectKind) -> u64 {
        let id = self.take_id();
        self.master.effects.push(EffectSlot::new(id, kind));
        id
    }

    pub fn master_mut(&mut self) -> &mut MasterBus {
        &mut self.master
    }
}
