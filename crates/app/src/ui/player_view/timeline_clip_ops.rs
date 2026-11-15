//! 时间线上片段与轨道头的编辑动作：拖入、删除、清除淡化、推子复位、静音 / 独奏 / 监听。
//!
//! 从 `timeline_edit` 拆出来：那边留下的是撤销栈、视图模式、传输控制与同步，
//! 这里只放「改工程里的片段 / 轨道」这一组动作，改谁一目了然。

use std::time::Instant;

use gpui_kit::*;

use ngy_daw::time::{frames_to_seconds, seconds_to_frames};

use super::view::PlayerView;

impl PlayerView {
    pub(super) fn drop_clip(
        &mut self,
        clip_id: u64,
        track_id: u64,
        x: f32,
        grab: f32,
        fine: bool,
        cx: &mut Context<Self>,
    ) {
        // 先确认片段和目标轨都还在，避免往撤销栈里塞一步空操作。
        if self.project.clip(clip_id).is_none()
            || !self.project.tracks.iter().any(|track| track.id == track_id)
        {
            return;
        }
        self.push_undo();

        let seconds = ((x - grab).max(0.0) / self.timeline_zoom) as f64;
        let raw = seconds_to_frames(seconds, self.project.sample_rate);
        // 吸附放在换算之后：先把鼠标位置换成帧，再决定要不要贴到边界上。
        let snapped = self.snap_frame(raw, Some(clip_id), fine);
        let start = snapped.position;
        if self.project.move_clip_to_track(clip_id, track_id, start) {
            self.sync_project();
            // 给条提示，用户才分得清刚才拖的是片段还是淡化把手；
            // 吸到东西时说一声，免得以为拖动失灵（片段自己跑了一格）。
            let hint = snapped
                .target
                .map(|target| format!("，吸到{}", target.label()))
                .unwrap_or_default();
            self.daw_notice = Some((
                format!(
                    "片段移到 {:.2} 秒{hint}",
                    frames_to_seconds(start, self.project.sample_rate)
                ),
                Instant::now(),
            ));
            cx.notify();
        }
    }

    /// 把片段的淡入淡出清零。菜单里用，比拖把手回原位快。
    pub(super) fn clear_clip_fades(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        if clip.fade_in == 0 && clip.fade_out == 0 {
            return;
        }
        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.fade_in = 0;
            clip.fade_out = 0;
        }
        self.sync_project();
        self.daw_notice = Some(("已清除淡入淡出".into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn remove_timeline_clip(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        if self.project.clip(clip_id).is_none() {
            return;
        }
        self.push_undo();
        self.project.remove_clip(clip_id);
        self.sync_project();
        self.daw_notice = Some(("片段已删除".into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn reset_track_gain(
        &mut self,
        track_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.track(track_id).is_none() {
            return;
        }
        self.push_undo();
        if let Some(track) = self.project.track_mut(track_id) {
            track.gain_db = 0.0;
        }
        self.sync_project();
        self.refresh_track_sliders(window, cx);
        cx.notify();
    }

    pub(super) fn toggle_track_mute(&mut self, track_id: u64, cx: &mut Context<Self>) {
        if self.project.track(track_id).is_none() {
            return;
        }
        self.push_undo();
        if let Some(track) = self.project.track_mut(track_id) {
            track.mute = !track.mute;
        }
        self.sync_project();
        cx.notify();
    }

    /// 监听开关。输入只有一路，所以这是「谁在监听」而不是「各自开不开」：
    /// 打开一条就把其余全部关掉。
    pub(super) fn toggle_track_monitor(&mut self, track_id: u64, cx: &mut Context<Self>) {
        let Some(track) = self.project.track(track_id) else {
            return;
        };
        if track.is_bus() {
            self.daw_notice = Some(("总线没有输入，监听不了".into(), Instant::now()));
            cx.notify();
            return;
        }
        let turning_on = !track.monitor;
        self.push_undo();
        for item in &mut self.project.tracks {
            item.monitor = turning_on && item.id == track_id;
        }
        self.sync_project();
        self.daw_notice = Some((
            if turning_on {
                // 软件监听必然有延迟（输入缓冲 + 一个混音块），别让人以为是零延迟。
                "监听：开（有延迟；戴耳机，别对着音箱开）".into()
            } else {
                "监听：关".into()
            },
            Instant::now(),
        ));
        cx.notify();
    }

    pub(super) fn toggle_track_solo(&mut self, track_id: u64, cx: &mut Context<Self>) {
        if self.project.track(track_id).is_none() {
            return;
        }
        self.push_undo();
        if let Some(track) = self.project.track_mut(track_id) {
            track.solo = !track.solo;
        }
        self.sync_project();
        cx.notify();
    }

    pub(super) fn remove_timeline_track(&mut self, track_id: u64, cx: &mut Context<Self>) {
        if self.project.track(track_id).is_none() {
            return;
        }
        self.push_undo();
        self.project.tracks.retain(|track| track.id != track_id);
        self.project.prune_comps();
        // 被删的轨可能正是别人的输出 / 发送 / 侧链目标：一并清掉。留着的话
        // 下次加载会被 `validate` 拦下，工程就成了一份打不开的文件。
        for track in &mut self.project.tracks {
            if track.output == Some(track_id) {
                track.output = None;
            }
            track.sends.retain(|send| send.target != track_id);
            for slot in &mut track.effects {
                if slot.params.sidechain == Some(track_id) {
                    slot.params.sidechain = None;
                }
            }
        }
        self.track_sliders.remove(&track_id);
        self.mixer_sliders.remove(&track_id);
        self.mixer_drag = None;
        self.slot_param_drag = None;
        self.sync_project();
        cx.notify();
    }
}
