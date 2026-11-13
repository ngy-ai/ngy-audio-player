//! 把路径收进列表：去重、占位、后台补标签、cue 分轨展开。
//!
//! 文件一进列表就先落盘、先出占位行，标签晚几百毫秒出现没关系。

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::cue;
use ngy_audio_engine::engine::same_track;
use ngy_audio_engine::format;
use ngy_audio_engine::meta::{TimeWindow, TrackMeta};

use super::queue::{path_key, track_key};
use super::view::PlayerView;

/// 待探测的一条曲目：路径，以及分轨的时间窗（整轨为 `None`）。
pub(super) type ProbeEntry = (PathBuf, Option<TimeWindow>);

impl PlayerView {
    /// `play_first` 为真时，无论当前是否在播，都立刻切到这批文件的第一首。
    pub(super) fn add_paths(
        &mut self,
        paths: Vec<PathBuf>,
        play_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // .cue 不是音频文件而是一张分轨表：展开成多条曲目再入列表。
        let (cues, audio): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|path| cue::is_cue_path(path));
        if !cues.is_empty() {
            self.add_cue_sheets(cues, play_first, window, cx);
        }

        let mut paths: Vec<PathBuf> = audio
            .into_iter()
            .filter(|path| format::is_audio_path(path))
            .collect();
        paths.sort();
        paths.dedup();
        if paths.is_empty() {
            self.notice = Some(("这些文件不是支持的音频格式".into(), Instant::now()));
            cx.notify();
            return;
        }

        // 同一个文件只进列表一次：重复拖放、文件夹里重叠的目录都会撞上这一条。
        let mut seen: HashSet<String> = self
            .active_tracks()
            .iter()
            .map(|track| path_key(&track.path))
            .collect();
        let requested_first = paths.first().map(|path| path_key(path));
        let mut duplicates = 0usize;
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| {
                let fresh = seen.insert(path_key(path));
                if !fresh {
                    duplicates += 1;
                }
                fresh
            })
            .collect();

        if paths.is_empty() {
            // 「打开文件」点了列表里已有的那首：切过去播，而不是什么都不发生。
            if play_first
                && let Some(key) = requested_first
                && let Some(index) = self
                    .active_tracks()
                    .iter()
                    .position(|track| path_key(&track.path) == key)
            {
                self.play_index(index, window, cx);
                return;
            }
            self.notice = Some((
                format!("已经在当前列表里，跳过 {duplicates} 首"),
                Instant::now(),
            ));
            cx.notify();
            return;
        }

        let list_id = self.playlists[self.active].id;
        let start = self.playlists[self.active].tracks.len();
        // 先放占位：文件名立刻出现在列表里，标签慢慢补。
        for path in &paths {
            self.playlists[self.active].push_now(Arc::new(TrackMeta::placeholder(path)));
        }
        self.probe_tracks(
            list_id,
            paths.iter().map(|path| (path.clone(), None)).collect(),
            cx,
        );
        self.refresh_view();
        // 路径已经定了，标签只是展示信息：先落盘，「退出后列表还在」不依赖探测。
        self.save_library();

        let added = paths.len();
        // 外部音频一律接在播放列表末尾：打开一堆文件不该把正在听的那首挤掉。
        let fresh = self.playlists[self.active].tracks[start..].to_vec();
        let queued = self.enqueue_fresh(&fresh);
        if play_first || self.playing.is_none() {
            if let Some(position) = queued {
                self.start_playing(position, window, cx);
            }
        } else {
            let text = if duplicates > 0 {
                format!("已加入 {added} 首，跳过 {duplicates} 首重复")
            } else {
                format!("已加入 {added} 首")
            };
            self.notice = Some((text, Instant::now()));
            cx.notify();
        }
    }

    /// 把刚收进来的曲目接到播放列表末尾，返回它们在新队列里的起点。
    ///
    /// 已经在播放列表里的（比如这首之前从别的歌单播过）不去重成「什么都没发生」：
    /// 用户「打开」它就是想听，于是退回去找它在队列里的位置。
    pub(super) fn enqueue_fresh(&mut self, fresh: &[Arc<TrackMeta>]) -> Option<usize> {
        let first = fresh.first()?;
        self.append_to_queue(fresh.to_vec()).or_else(|| {
            self.queue
                .iter()
                .position(|queued| same_track(queued, first))
        })
    }

    /// 展开 cue 分轨表。要读一次整轨标签（最后一首的终点靠它），放后台跑。
    fn add_cue_sheets(
        &mut self,
        cues: Vec<PathBuf>,
        play_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.expand_cues_then(cues, window, cx, move |this, tracks, window, cx| {
            this.insert_tracks(tracks, play_first, window, cx);
        });
    }

    /// 后台展开 CUE 分轨表，回来交给 `then`（拿到的曲目已带时间窗）。
    pub(super) fn expand_cues_then(
        &self,
        cues: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<TrackMeta>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let task = cx.background_executor().spawn(async move {
            let mut tracks = Vec::new();
            for cue in cues {
                match cue::expand(&cue) {
                    Ok(mut expanded) => tracks.append(&mut expanded),
                    Err(error) => eprintln!("[cue] {}: {error:#}", cue.display()),
                }
            }
            tracks
        });
        cx.spawn_in(window, async move |this, cx| {
            let tracks = task.await;
            let _ = this.update_in(cx, |this, window, cx| then(this, tracks, window, cx));
        })
        .detach();
    }

    /// 把已经带着完整元数据（含时间窗）的曲目直接放进列表。
    fn insert_tracks(
        &mut self,
        metas: Vec<TrackMeta>,
        play_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if metas.is_empty() {
            self.notice = Some(("这张 cue 里没有可用的分轨".into(), Instant::now()));
            cx.notify();
            return;
        }

        let mut seen: HashSet<String> = self
            .active_tracks()
            .iter()
            .map(|track| track_key(track))
            .collect();
        let start = self.playlists[self.active].tracks.len();
        let mut added = 0usize;
        for meta in metas {
            if seen.insert(track_key(&meta)) {
                self.playlists[self.active].push_now(Arc::new(meta));
                added += 1;
            }
        }
        if added == 0 {
            self.notice = Some(("这些分轨已经在列表里了".into(), Instant::now()));
            cx.notify();
            return;
        }

        self.refresh_view();
        self.save_library();
        let fresh = self.playlists[self.active].tracks[start..].to_vec();
        let queued = self.enqueue_fresh(&fresh);
        if play_first || self.playing.is_none() {
            if let Some(position) = queued {
                self.start_playing(position, window, cx);
            }
        } else {
            self.notice = Some((format!("已加入 {added} 首分轨"), Instant::now()));
            cx.notify();
        }
    }

    /// 后台读标签，回来后按「列表 id + 路径」回填。
    ///
    /// 用 id 而不是下标：用户中途重排、删歌、切列表都不会写错位置。刚启动恢复
    /// 播放列表时也走这条路——先把路径铺进列表，标签晚几百毫秒出现没关系。
    pub(super) fn probe_tracks(
        &mut self,
        list_id: u64,
        entries: Vec<ProbeEntry>,
        cx: &mut Context<Self>,
    ) {
        self.probe_entries(entries, Some(list_id), cx);
    }

    /// 只进了播放列表、没有歌单可回填的曲目（「外部打开」）：标签回来后只换队列。
    pub(super) fn probe_queue(&mut self, entries: Vec<ProbeEntry>, cx: &mut Context<Self>) {
        self.probe_entries(entries, None, cx);
    }

    fn probe_entries(
        &mut self,
        entries: Vec<ProbeEntry>,
        list_id: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if entries.is_empty() {
            return;
        }
        let task = cx.background_executor().spawn(async move {
            entries
                .into_iter()
                .map(|(path, window)| {
                    Arc::new(match window {
                        Some(window) => TrackMeta::probe_window(&path, window),
                        None => TrackMeta::probe(&path),
                    })
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let metas = task.await;
            let _ = this.update(cx, |this, cx| this.apply_probed_metas(&metas, list_id, cx));
        })
        .detach();
    }

    /// 探测结果回来了：把占位曲目换成真标签。`list_id` 为 `None` 表示这批曲目只活在队列里。
    fn apply_probed_metas(
        &mut self,
        metas: &[Arc<TrackMeta>],
        list_id: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(list) =
            list_id.and_then(|id| self.playlists.iter_mut().find(|list| list.id == id))
        {
            for meta in metas {
                // 分轨曲目的路径相同，必须连时间窗一起比，否则整张碟
                // 会被同一个标签覆盖成同名曲目。
                if let Some(slot) = list.tracks.iter_mut().find(|track| same_track(track, meta)) {
                    *slot = meta.clone();
                }
            }
        }

        // 播放列表里存的是加入时的快照：标签回来之后要一起换掉，
        // 否则播放列表里还是「文件名 + 0:00」那一版。
        for meta in metas {
            if let Some(slot) = self
                .queue
                .iter_mut()
                .find(|queued| same_track(queued, meta))
            {
                *slot = meta.clone();
            }
        }

        // 正在响的那首可能还是占位曲目：换成探测结果。
        //
        // 标签回来之后重新看一次封面：`start_playing` 当时拿到的还是占位曲目，
        // 它没有封面，`cover_for` 却已经把路径记下了——不把这条记录清掉，
        // `load_cover` 会以为「这首看过、就是没封面」，封面永远不上屏。
        let updated = self
            .playing
            .as_ref()
            .and_then(|playing| metas.iter().find(|meta| same_track(meta, playing)).cloned());
        if let Some(track) = updated {
            // 引擎里存的可能还是占位曲目（没有时长），把真实标签补进去，
            // 否则进度条算不出比例、总时长显示 0:00。
            if let Some(player) = &self.player {
                player.refresh_metadata(track.clone());
            }
            if self.cover.is_none() && self.cover_for.as_ref() == Some(&track.path) {
                self.cover_for = None;
            }
            self.playing = Some(track.clone());
            self.load_cover(&track, cx);
        }
        // 标签回来了：按标题/艺人排序的列表要跟着重排，引擎里的队列也换成新元数据。
        self.refresh_view();
        self.sync_engine_queue();
        cx.notify();
    }
}
