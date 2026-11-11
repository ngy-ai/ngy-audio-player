//! 时间线的编辑动作：轨道、片段、增益与工程存盘。
//!
//! 和渲染分开：这里只改 `PlayerView` 的状态并同步给混音线程，不生产元素。

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::*;

use ngy_audio_engine::meta::TrackMeta;
use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN};
use ngy_daw::engine::DawEngine;
use ngy_daw::project::{Clip, MAX_GAIN_DB, MIN_GAIN_DB, Project};
use ngy_daw::time::{frames_to_seconds, seconds_to_frames};

use super::mixer::MixerParam;
use super::timeline::ViewMode;
use super::view::PlayerView;

/// 缩放范围。太密看不清刻度，太疏一屏只有一秒。
const MIN_ZOOM: f32 = 4.0;
const MAX_ZOOM: f32 = 400.0;

/// 撤销栈最多留多少步。工程快照只有几 KB，但也不该无限长。
const UNDO_LIMIT: usize = 100;

/// 一条轨的两个推子。
///
/// `Entity` 只能在非渲染路径创建，所以跟着轨道增删同步，而不是每次渲染新建。
pub(super) struct TrackSliders {
    pub(super) gain: Entity<SliderState>,
    pub(super) pan: Entity<SliderState>,
}

fn slider_number(value: &SliderValue) -> Option<f32> {
    match value {
        SliderValue::Single(value) => Some(*value),
        // 范围滑块用不上，直接忽略。
        SliderValue::Range(_, _) => None,
    }
}

/// 声像的短标签：中间是 C，左右按百分比。
pub(super) fn pan_label(pan: f32) -> String {
    if pan.abs() < 0.01 {
        "C".to_string()
    } else if pan < 0.0 {
        format!("L{:.0}", -pan * 100.0)
    } else {
        format!("R{:.0}", pan * 100.0)
    }
}

impl PlayerView {
    /// 任何会改工程的操作，都在动手之前压一份快照。
    ///
    /// 快照式比命令式省事：不用给每种编辑写 revert，也不会因为漏写 revert
    /// 让撤销把状态改坏。代价是每步几百 KB 内存，100 步封顶。
    pub(super) fn push_undo(&mut self) {
        let snapshot = self.project.clone();
        self.push_undo_snapshot(snapshot);
    }

    /// 压一份现成的快照。自动化录制在开录前就抓好了快照，合并时再压进栈。
    pub(super) fn push_undo_snapshot(&mut self, snapshot: Project) {
        self.undo.push(snapshot);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 工程的增益 / 声像被代码改过之后，让推子跟上。
    ///
    /// 直接重建而不是逐个设值：撤销可能把整条轨恢复回来，
    /// 逐个更新还得处理「轨道重新出现」。重建只在撤销、重做这类低频操作上做。
    fn refresh_track_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.track_sliders.clear();
        self.sync_track_sliders(window, cx);
    }

    pub(super) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(previous) = self.undo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.project, previous);
        self.redo.push(current);
        self.sync_project();
        self.refresh_track_sliders(window, cx);
        self.daw_notice = Some(("已撤销".into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.redo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.project, next);
        self.undo.push(current);
        self.sync_project();
        self.refresh_track_sliders(window, cx);
        self.daw_notice = Some(("已重做".into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn set_view_mode(
        &mut self,
        mode: ViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode == mode {
            return;
        }
        // 两套**引擎**（播放器与多轨混音）都往同一个默认设备送声音，涉及时间线
        // 的切换要先把播放器停住，否则用户会同时听到歌和多轨，分不清是哪一路。
        // 频谱视图用的是同一个播放器，不用停。
        let touches_timeline = self.mode == ViewMode::Timeline || mode == ViewMode::Timeline;
        self.mode = mode;
        if touches_timeline {
            // 两套引擎的秒数不能互相沿用，切换时把预览与待落定命令一起丢掉。
            self.scrubbing = false;
            self.seek_pending = None;
            if let Some(player) = &self.player {
                player.set_paused(true);
            }
        }
        match mode {
            ViewMode::Timeline => {
                self.ensure_daw(cx);
                self.sync_track_sliders(window, cx);
            }
            // 切走时把时间线的输出流放掉，别一直占着设备。
            ViewMode::Player | ViewMode::Spectral => {
                // 走之前把还在录的自动化收笔：输出流一放，混音线程就没了。
                self.finish_automation_write(cx);
                self.daw = None;
            }
        }
        if mode != ViewMode::Spectral {
            self.stop_preview(cx);
            // 关面板不等于放弃修复：按曲目存起来，下次打开接着改。
            self.remember_spectral_edits(cx);
            self.spectral = None;
        }
        cx.notify();
    }

    /// 第一次进时间线才打开输出设备：没进这个视图的人不该为它付代价。
    pub(super) fn ensure_daw(&mut self, cx: &mut Context<Self>) {
        if self.daw.is_some() {
            return;
        }
        match DawEngine::new(self.project.sample_rate) {
            Ok(engine) => {
                engine.set_project(self.project.clone());
                if self.loop_selection {
                    engine.set_loop(self.export_range);
                }
                self.daw = Some(engine);
                self.daw_notice = None;
            }
            Err(error) => {
                self.daw_notice = Some((format!("打开音频输出失败：{error:#}"), Instant::now()));
            }
        }
        cx.notify();
    }

    pub(super) fn new_project(&mut self, cx: &mut Context<Self>) {
        let rate = self.project.sample_rate;
        self.project = Project::new("未命名工程", rate);
        self.project_path = None;
        self.project_dirty = false;
        self.autosave_at = None;
        // 新工程不是「上一份工程的一步编辑」，撤销不该退回去。
        self.undo.clear();
        self.redo.clear();
        self.scrubbing = false;
        self.seek_pending = None;
        self.punch_enabled = false;
        self.loop_selection = false;
        self.track_sliders.clear();
        self.mixer_sliders.clear();
        self.mixer_drag = None;
        self.slot_param_drag = None;
        if let Some(engine) = &self.daw {
            engine.set_project(self.project.clone());
        }
        self.daw_notice = Some(("已新建工程".into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn daw_toggle(&mut self, cx: &mut Context<Self>) {
        self.ensure_daw(cx);
        if let Some(engine) = &self.daw {
            engine.toggle();
        }
        cx.notify();
    }

    /// 界面显示的播放头：拖动预览或刚发出的定位命令优先于尚未落定的引擎读数。
    pub(super) fn daw_position(&self) -> f64 {
        if let Some((target, _)) = self.seek_pending {
            return target;
        }
        self.daw
            .as_ref()
            .map(|engine| engine.position_seconds())
            .unwrap_or(0.0)
    }

    pub(super) fn daw_seek_to(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let length = self.project.length();
        if length == 0 {
            return;
        }
        let rate = self.project.sample_rate;
        let seconds = if seconds.is_finite() { seconds } else { 0.0 };
        let mut frames = seconds_to_frames(seconds, rate).min(length);
        if self.loop_selection
            && let Some((start, end)) = self.export_range
            && (frames < start || frames >= end)
        {
            frames = start;
        }
        let Some(engine) = &self.daw else {
            return;
        };
        engine.seek(frames);
        self.seek_pending = Some((frames_to_seconds(frames, rate), Instant::now()));
        self.scrubbing = false;
        cx.notify();
    }

    pub(super) fn daw_seek_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        let target = self.daw_position() + delta;
        self.daw_seek_to(target, cx);
    }

    pub(super) fn daw_rewind(&mut self, cx: &mut Context<Self>) {
        self.daw_seek_to(0.0, cx);
    }

    pub(super) fn zoom_timeline(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.timeline_zoom = (self.timeline_zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        cx.notify();
    }

    /// 左右平移时间线，`fraction` 是视口宽度的比例（负数向左）。
    ///
    /// 滚轮在 gpui 的 `Overflow::Scroll` 里怎么分发不确定，所以给一对按钮做兜底，
    /// 不依赖触控板或 shift+滚轮。
    pub(super) fn pan_timeline(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let viewport = f32::from(self.timeline_scroll.bounds().size.width);
        let step = viewport.max(200.0) * fraction;
        let current = self.timeline_scroll.offset();
        let next = (f32::from(current.x) + step).max(0.0);
        self.timeline_scroll.set_offset(point(px(next), current.y));
        cx.notify();
    }

    /// 把视口滚到播放头附近。留 120px 左边距，播放头不会贴在视口边缘。
    pub(super) fn follow_playhead(&mut self, cx: &mut Context<Self>) {
        let seconds = self.daw_position();
        let x = (seconds as f32 * self.timeline_zoom - 120.0).max(0.0);
        self.timeline_scroll.set_offset(point(px(x), px(0.0)));
        cx.notify();
    }

    /// 工程改动后整份同步给混音线程。
    ///
    /// 切片二还是「重发整份 + 重建解码器」：拖动松手时会有一下极短的停顿，
    /// 但不会出现界面和声音各说各话。增量更新留给后面。
    pub(super) fn sync_project(&mut self) {
        self.schedule_autosave();
        if let Some(engine) = &self.daw {
            engine.set_project(self.project.clone());
        }
    }

    /// 只换了当前 take：同样整份同步，但让引擎在切换点做 5 ms 淡出 / 淡入。
    pub(super) fn sync_active_take(&mut self) {
        self.schedule_autosave();
        if let Some(engine) = &self.daw {
            engine.switch_take(self.project.clone());
        }
    }

    /// 补齐 / 清理每轨的推子。轨道增删、工程加载后调用一次。
    pub(super) fn sync_track_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alive: Vec<u64> = self.project.tracks.iter().map(|track| track.id).collect();
        self.track_sliders.retain(|id, _| alive.contains(id));

        let missing: Vec<(u64, f32, f32)> = self
            .project
            .tracks
            .iter()
            .filter(|track| !self.track_sliders.contains_key(&track.id))
            .map(|track| (track.id, track.gain_db, track.pan))
            .collect();

        for (track_id, gain_db, pan) in missing {
            let gain = cx.new(|_| {
                SliderState::new()
                    .min(MIN_GAIN_DB)
                    .max(MAX_GAIN_DB)
                    .step(0.5)
                    .default_value(gain_db)
            });
            let pan_state = cx.new(|_| {
                SliderState::new()
                    .min(-1.0)
                    .max(1.0)
                    .step(0.01)
                    .default_value(pan)
            });

            // 拖动的每一帧都会触发 Change。只在第一次压撤销栈，
            // 否则拖一次滑块就能把 100 步的历史全填满。
            let dragging = Rc::new(Cell::new(false));
            cx.subscribe_in(&gain, window, {
                let dragging = dragging.clone();
                move |this, _, event: &SliderEvent, window, cx| {
                    let released = matches!(event, SliderEvent::Release(_));
                    let value = match event {
                        SliderEvent::Change(value) | SliderEvent::Release(value) => {
                            slider_number(value)
                        }
                    };
                    let Some(value) = value else { return };
                    let value = value.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
                    // 同时写参数快照：不等整份 `SetProject`，混音线程这一块就跟上了。
                    if let Some(engine) = &this.daw {
                        engine.set_track_gain(track_id, value);
                    }
                    if !released && !dragging.replace(true) {
                        // 要录自动化时，撤销快照由录制自己压一份（它能覆盖整段动作）。
                        match this.automation_record_lane(track_id, PARAM_GAIN) {
                            Some(lane) => this.begin_automation_write(lane, false),
                            None => this.push_undo(),
                        }
                    }
                    if released {
                        dragging.set(false);
                        this.end_manual_write(cx);
                    }
                    if let Some(track) = this.project.track_mut(track_id) {
                        track.gain_db = value;
                    }
                    // 混音器面板开着时，那边的推子读的是同一份值。
                    this.push_mixer_slider(track_id, MixerParam::Gain, value, window, cx);
                    this.sync_project();
                    cx.notify();
                }
            })
            .detach();

            let dragging = Rc::new(Cell::new(false));
            cx.subscribe_in(&pan_state, window, {
                let dragging = dragging.clone();
                move |this, _, event: &SliderEvent, window, cx| {
                    let released = matches!(event, SliderEvent::Release(_));
                    let value = match event {
                        SliderEvent::Change(value) | SliderEvent::Release(value) => {
                            slider_number(value)
                        }
                    };
                    let Some(value) = value else { return };
                    let value = value.clamp(-1.0, 1.0);
                    if let Some(engine) = &this.daw {
                        engine.set_track_pan(track_id, value);
                    }
                    if !released && !dragging.replace(true) {
                        match this.automation_record_lane(track_id, PARAM_PAN) {
                            Some(lane) => this.begin_automation_write(lane, false),
                            None => this.push_undo(),
                        }
                    }
                    if released {
                        dragging.set(false);
                        this.end_manual_write(cx);
                    }
                    if let Some(track) = this.project.track_mut(track_id) {
                        track.pan = value;
                    }
                    this.push_mixer_slider(track_id, MixerParam::Pan, value, window, cx);
                    this.sync_project();
                    cx.notify();
                }
            })
            .detach();

            self.track_sliders.insert(
                track_id,
                TrackSliders {
                    gain,
                    pan: pan_state,
                },
            );
        }

        // 混音器也有一份推子，一起补齐并把工程值写回。
        self.sync_mixer_sliders(window, cx);
    }

    /// 片段被拖到 `track_id` 轨的 `x` 像素处：换算成帧再改起点（跨轨也可以）。
    ///
    /// `grab` 是抓取点在片段内的像素位置，减掉它片段才不会跳到鼠标下面。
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

    /// 选一个文件加到新轨道上。时长探测在后台跑，避免大文件卡住界面。
    pub(super) fn add_track_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("添加轨道");

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("选择要放进时间线的音频文件")
                        .add_filter("音频", ngy_audio_engine::supported_extensions())
                        .pick_file()
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                if let Some(path) = picked {
                    this.add_track_from_path(path, window, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_track_from_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let meta = TrackMeta::probe(&path);
        self.add_track_from_meta(&meta, window, cx);
    }

    /// 用已有的元数据加一条轨道。
    ///
    /// 从播放列表添加时直接复用列表里的元数据，不必再探测一次文件。
    pub(super) fn add_track_from_meta(
        &mut self,
        meta: &TrackMeta,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        // 分轨条目只取整轨里的一段：`offset` 让混音器从素材内部接着读，
        // 长度取窗口长度而不是整轨时长。
        let (offset_seconds, seconds) = match &meta.window {
            Some(window) => (window.start.as_secs_f64(), window.len().as_secs_f64()),
            None => (
                0.0,
                meta.duration
                    .map(|duration| duration.as_secs_f64())
                    .unwrap_or(0.0),
            ),
        };
        let offset = seconds_to_frames(offset_seconds, rate);
        let length = seconds_to_frames(seconds, rate);
        if length == 0 {
            self.daw_notice = Some((
                format!("读不出时长，没法放进时间线：{}", meta.path.display()),
                Instant::now(),
            ));
            cx.notify();
            return;
        }

        let name = if meta.title.is_empty() {
            meta.path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("音频轨")
                .to_string()
        } else {
            meta.title.clone()
        };

        self.push_undo();
        let track_id = self.project.add_track(name);
        let mut clip = Clip::new(meta.path.clone(), 0, length);
        clip.offset = offset;
        self.project.add_clip(track_id, clip);
        self.sync_project();
        // 新轨道要有自己的推子，否则轨道头上会缺一截。
        self.sync_track_sliders(window, cx);
        self.daw_notice = Some(("已添加轨道".into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn save_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("保存工程");

        let suggested = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("保存工程")
                        .add_filter("声波工程", &["ngyproj"])
                        .set_file_name("未命名工程.ngyproj");
                    if let Some(directory) = suggested.as_ref().and_then(|path| path.parent()) {
                        dialog = dialog.set_directory(directory);
                    }
                    dialog.save_file()
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.dialog_open = None;
                let Some(path) = picked else {
                    return;
                };
                // 插件实例只在混音线程里，存盘前把状态块取回来写进工程；
                // 取不到（没开引擎 / 插件没实现 state）就保留上一次的状态。
                this.refresh_plugin_states();
                // 工程文件就是一份 JSON，几 KB；同步写不会卡到可感知。
                match ngy_daw::project::save(&this.project, &path) {
                    Ok(()) => {
                        this.project_path = Some(path.clone());
                        this.daw_notice =
                            Some((format!("已保存：{}", path.display()), Instant::now()));
                        this.clear_recovery_after_save();
                    }
                    Err(error) => {
                        this.daw_notice = Some((format!("保存失败：{error:#}"), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("打开工程");

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("打开工程")
                        .add_filter("声波工程", &["ngyproj"])
                        .pick_file()
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                let Some(path) = picked else {
                    return;
                };
                match ngy_daw::project::load(&path) {
                    Ok(project) => {
                        // 工程采样率可能和当前混音器不一致，只能换一个引擎。
                        let rate_changed = project.sample_rate != this.project.sample_rate;
                        this.project = project;
                        this.project_path = Some(path);
                        this.project_dirty = false;
                        this.autosave_at = None;
                        // 打开的是另一份工程，之前那份的撤销历史和推子都不该跟过来。
                        this.undo.clear();
                        this.redo.clear();
                        this.track_sliders.clear();
                        this.mixer_sliders.clear();
                        this.mixer_drag = None;
                        this.slot_param_drag = None;
                        if this.mode == ViewMode::Timeline {
                            if rate_changed {
                                this.daw = None;
                                this.ensure_daw(cx);
                            } else if let Some(engine) = &this.daw {
                                engine.set_project(this.project.clone());
                            }
                        }
                        this.sync_track_sliders(window, cx);
                        this.daw_notice = Some(("工程已打开".into(), Instant::now()));
                        // 素材可能被移走了：先说出来，别等播放到那一段才失败。
                        this.notice_missing_sources(cx);
                        this.notice_missing_plugins(cx);
                    }
                    Err(error) => {
                        this.daw_notice = Some((format!("打开失败：{error:#}"), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
