//! 时间线的编辑动作：轨道、片段、增益与工程存盘。
//!
//! 和渲染分开：这里只改 `PlayerView` 的状态并同步给混音线程，不生产元素。

use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::meta::TrackMeta;
use ngy_daw::engine::DawEngine;
use ngy_daw::project::{Clip, MAX_GAIN_DB, MIN_GAIN_DB, Project};
use ngy_daw::time::seconds_to_frames;

use super::timeline::ViewMode;
use super::view::PlayerView;

/// 缩放范围。太密看不清刻度，太疏一屏只有一秒。
const MIN_ZOOM: f32 = 4.0;
const MAX_ZOOM: f32 = 400.0;

impl PlayerView {
    pub(super) fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        // 两套引擎都往同一个默认设备送声音，切过来时先把播放器停住，
        // 否则用户会同时听到歌和多轨，而且分不清是哪一路。
        if let Some(player) = &self.player {
            player.set_paused(true);
        }
        match mode {
            ViewMode::Timeline => self.ensure_daw(cx),
            // 切回播放器时把时间线的输出流放掉，别一直占着设备。
            ViewMode::Player => self.daw = None,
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
                self.daw_notice = Some((
                    format!("打开音频输出失败：{error:#}"),
                    Instant::now(),
                ));
            }
        }
        cx.notify();
    }

    pub(super) fn new_project(&mut self, cx: &mut Context<Self>) {
        let rate = self.project.sample_rate;
        self.project = Project::new("未命名工程", rate);
        self.project_path = None;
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

    /// 工程改动后整份同步给混音线程。
    ///
    /// 切片二还是「重发整份 + 重建解码器」：拖动松手时会有一下极短的停顿，
    /// 但不会出现界面和声音各说各话。增量更新留给后面。
    fn sync_project(&self) {
        if let Some(engine) = &self.daw {
            engine.set_project(self.project.clone());
        }
    }

    /// 片段被拖到 `track_id` 轨的 `x` 像素处：换算成帧再改起点（跨轨也可以）。
    ///
    /// 现在按「左边缘跟随落点」处理，不记抓取偏移；拖动长片段时开头会跳一下。
    pub(super) fn drop_clip(
        &mut self,
        clip_id: u64,
        track_id: u64,
        x: f32,
        cx: &mut Context<Self>,
    ) {
        let seconds = (x / self.timeline_zoom).max(0.0) as f64;
        let start = seconds_to_frames(seconds, self.project.sample_rate);
        if self
            .project
            .move_clip_to_track(clip_id, track_id, start)
        {
            self.sync_project();
            cx.notify();
        }
    }

    pub(super) fn remove_timeline_clip(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        if self.project.remove_clip(clip_id).is_some() {
            self.sync_project();
            self.daw_notice = Some(("片段已删除".into(), Instant::now()));
            cx.notify();
        }
    }

    pub(super) fn split_clip_at_playhead(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let position = self
            .daw
            .as_ref()
            .map(|engine| {
                seconds_to_frames(engine.position_seconds(), self.project.sample_rate)
            })
            .unwrap_or(0);
        if self.project.split_clip(clip_id, position).is_some() {
            self.sync_project();
            self.daw_notice = Some(("已在播放头处切分".into(), Instant::now()));
        } else {
            self.daw_notice = Some(("把播放头移到片段中间再切".into(), Instant::now()));
        }
        cx.notify();
    }

    pub(super) fn nudge_track_gain(&mut self, track_id: u64, delta: f32, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(track) = self.project.track_mut(track_id) {
            track.gain_db = (track.gain_db + delta).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
            changed = true;
        }
        if changed {
            self.sync_project();
            cx.notify();
        }
    }

    pub(super) fn reset_track_gain(&mut self, track_id: u64, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(track) = self.project.track_mut(track_id) {
            track.gain_db = 0.0;
            changed = true;
        }
        if changed {
            self.sync_project();
            cx.notify();
        }
    }

    pub(super) fn toggle_track_mute(&mut self, track_id: u64, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(track) = self.project.track_mut(track_id) {
            track.mute = !track.mute;
            changed = true;
        }
        if changed {
            self.sync_project();
            cx.notify();
        }
    }

    pub(super) fn toggle_track_solo(&mut self, track_id: u64, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(track) = self.project.track_mut(track_id) {
            track.solo = !track.solo;
            changed = true;
        }
        if changed {
            self.sync_project();
            cx.notify();
        }
    }

    pub(super) fn remove_timeline_track(&mut self, track_id: u64, cx: &mut Context<Self>) {
        self.project.tracks.retain(|track| track.id != track_id);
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

            let _ = this.update_in(cx, |this, _, cx| {
                this.dialog_open = None;
                if let Some(path) = picked {
                    this.add_track_from_path(path);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_track_from_path(&mut self, path: PathBuf) {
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

        let track_id = self.project.add_track(name);
        self.project
            .add_clip(track_id, Clip::new(path, 0, length));
        if let Some(engine) = &self.daw {
            engine.set_project(self.project.clone());
        }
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
                        this.daw_notice =
                            Some((format!("保存失败：{error:#}"), Instant::now()));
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

            let _ = this.update_in(cx, |this, _, cx| {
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
                        if this.mode == ViewMode::Timeline {
                            if rate_changed {
                                this.daw = None;
                                this.ensure_daw(cx);
                            } else if let Some(engine) = &this.daw {
                                engine.set_project(this.project.clone());
                            }
                        }
                        this.daw_notice = Some(("工程已打开".into(), Instant::now()));
                    }
                    Err(error) => {
                        this.daw_notice =
                            Some((format!("打开失败：{error:#}"), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
