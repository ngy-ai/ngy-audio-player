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
use ngy_daw::engine::DawEngine;
use ngy_daw::project::{Clip, MAX_GAIN_DB, MIN_GAIN_DB, Project};
use ngy_daw::time::{frames_to_seconds, seconds_to_frames};

use super::timeline::{FadeEdge, ViewMode, fade_frames_at};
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
    fn push_undo(&mut self) {
        self.undo.push(self.project.clone());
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
        if touches_timeline && let Some(player) = &self.player {
            player.set_paused(true);
        }
        match mode {
            ViewMode::Timeline => {
                self.ensure_daw(cx);
                self.sync_track_sliders(window, cx);
            }
            // 切走时把时间线的输出流放掉，别一直占着设备。
            ViewMode::Player | ViewMode::Spectral => self.daw = None,
        }
        if mode != ViewMode::Spectral {
            self.stop_preview(cx);
            self.spectral = None;
        }
        cx.notify();
    }

    /// 第一次进时间线才打开输出设备：没进这个视图的人不该为它付代价。
    fn ensure_daw(&mut self, cx: &mut Context<Self>) {
        if self.daw.is_some() {
            return;
        }
        match DawEngine::new(self.project.sample_rate) {
            Ok(engine) => {
                engine.set_project(self.project.clone());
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
        // 新工程不是「上一份工程的一步编辑」，撤销不该退回去。
        self.undo.clear();
        self.redo.clear();
        self.track_sliders.clear();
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

    pub(super) fn daw_rewind(&mut self, cx: &mut Context<Self>) {
        if let Some(engine) = &self.daw {
            engine.seek(0);
        }
        cx.notify();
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
        let seconds = self
            .daw
            .as_ref()
            .map(|engine| engine.position_seconds())
            .unwrap_or(0.0);
        let x = (seconds as f32 * self.timeline_zoom - 120.0).max(0.0);
        self.timeline_scroll.set_offset(point(px(x), px(0.0)));
        cx.notify();
    }

    /// 工程改动后整份同步给混音线程。
    ///
    /// 切片二还是「重发整份 + 重建解码器」：拖动松手时会有一下极短的停顿，
    /// 但不会出现界面和声音各说各话。增量更新留给后面。
    fn sync_project(&self) {
        if let Some(engine) = &self.daw {
            engine.set_project(self.project.clone());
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
                move |this, _, event: &SliderEvent, _, cx| {
                    let released = matches!(event, SliderEvent::Release(_));
                    let value = match event {
                        SliderEvent::Change(value) | SliderEvent::Release(value) => {
                            slider_number(value)
                        }
                    };
                    let Some(value) = value else { return };
                    if !released && !dragging.replace(true) {
                        this.push_undo();
                    }
                    if released {
                        dragging.set(false);
                    }
                    if let Some(track) = this.project.track_mut(track_id) {
                        track.gain_db = value.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
                    }
                    this.sync_project();
                    cx.notify();
                }
            })
            .detach();

            let dragging = Rc::new(Cell::new(false));
            cx.subscribe_in(&pan_state, window, {
                let dragging = dragging.clone();
                move |this, _, event: &SliderEvent, _, cx| {
                    let released = matches!(event, SliderEvent::Release(_));
                    let value = match event {
                        SliderEvent::Change(value) | SliderEvent::Release(value) => {
                            slider_number(value)
                        }
                    };
                    let Some(value) = value else { return };
                    if !released && !dragging.replace(true) {
                        this.push_undo();
                    }
                    if released {
                        dragging.set(false);
                    }
                    if let Some(track) = this.project.track_mut(track_id) {
                        track.pan = value.clamp(-1.0, 1.0);
                    }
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
        let start = seconds_to_frames(seconds, self.project.sample_rate);
        if self.project.move_clip_to_track(clip_id, track_id, start) {
            self.sync_project();
            // 给条提示，用户才分得清刚才拖的是片段还是淡化把手。
            self.daw_notice = Some((
                format!(
                    "片段移到 {:.2} 秒",
                    frames_to_seconds(start, self.project.sample_rate)
                ),
                Instant::now(),
            ));
            cx.notify();
        }
    }

    /// 拖动淡入 / 淡出把手时的实时长度。
    ///
    /// 只更新提示，不写工程：拖动中每动一下就压一次撤销栈，历史会被撑爆。
    pub(super) fn preview_fade(
        &mut self,
        clip_id: u64,
        edge: FadeEdge,
        x: f32,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        let zoom = self.timeline_zoom;
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let frames = fade_frames_at(edge, x, clip.start, clip.end(), zoom, rate, clip.length);
        self.daw_notice = Some((
            format!(
                "{}：{:.2} 秒（松手生效）",
                edge.label(),
                frames_to_seconds(frames, rate)
            ),
            Instant::now(),
        ));
        cx.notify();
    }

    /// 把淡入 / 淡出把手拖到轨道行的 `x` 像素处。
    ///
    /// 淡入量 = 鼠标到片段左边的距离，淡出量 = 鼠标到右边的距离，都夹在片段长度内。
    pub(super) fn drop_fade(
        &mut self,
        clip_id: u64,
        edge: FadeEdge,
        x: f32,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        let zoom = self.timeline_zoom;
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let frames = fade_frames_at(edge, x, clip.start, clip.end(), zoom, rate, clip.length);

        // 拖回原位不该产生一步空撤销，也不该白刷一遍混音参数。
        let current = match edge {
            FadeEdge::In => clip.fade_in,
            FadeEdge::Out => clip.fade_out,
        };
        if frames == current {
            return;
        }

        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            match edge {
                FadeEdge::In => clip.fade_in = frames,
                FadeEdge::Out => clip.fade_out = frames,
            }
        }
        // 只改淡化长度，混音器会走「结构没变」的快路径，不重建解码器。
        self.sync_project();
        self.daw_notice = Some((
            format!(
                "{}：{:.2} 秒",
                edge.label(),
                frames_to_seconds(frames, rate)
            ),
            Instant::now(),
        ));
        cx.notify();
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

    pub(super) fn split_clip_at_playhead(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let position = self
            .daw
            .as_ref()
            .map(|engine| seconds_to_frames(engine.position_seconds(), self.project.sample_rate))
            .unwrap_or(0);

        let inside = self
            .project
            .clip(clip_id)
            .is_some_and(|clip| position > clip.start && position < clip.end());
        if !inside {
            self.daw_notice = Some(("把播放头移到片段中间再切".into(), Instant::now()));
            cx.notify();
            return;
        }

        self.push_undo();
        self.project.split_clip(clip_id, position);
        self.sync_project();
        self.daw_notice = Some(("已在播放头处切分".into(), Instant::now()));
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
        self.track_sliders.remove(&track_id);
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
        let seconds = meta
            .duration
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        let length = seconds_to_frames(seconds, self.project.sample_rate);
        if length == 0 {
            self.daw_notice = Some((
                format!("读不出时长，没法放进时间线：{}", path.display()),
                Instant::now(),
            ));
            return;
        }

        let name = if meta.title.is_empty() {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("音频轨")
                .to_string()
        } else {
            meta.title.clone()
        };

        self.push_undo();
        let track_id = self.project.add_track(name);
        self.project.add_clip(track_id, Clip::new(path, 0, length));
        self.sync_project();
        // 新轨道要有自己的推子，否则轨道头上会缺一截。
        self.sync_track_sliders(window, cx);
        self.daw_notice = Some(("已添加轨道".into(), Instant::now()));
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
                // 工程文件就是一份 JSON，几 KB；同步写不会卡到可感知。
                match ngy_daw::project::save(&this.project, &path) {
                    Ok(()) => {
                        this.project_path = Some(path.clone());
                        this.daw_notice =
                            Some((format!("已保存：{}", path.display()), Instant::now()));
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
                        // 打开的是另一份工程，之前那份的撤销历史和推子都不该跟过来。
                        this.undo.clear();
                        this.redo.clear();
                        this.track_sliders.clear();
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
