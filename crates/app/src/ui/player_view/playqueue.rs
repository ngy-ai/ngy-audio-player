//! 全局播放列表：歌单是曲库，真正送进引擎的只有这一份。
//!
//! 只有三种写入方式：
//! - 「播放全部」/ 点歌单里的某一行：换掉整条播放列表；
//! - 「添加全部至播放列表」/ 打开外部音频：往后追加，跳过已经在里面的；
//! - 歌单的增删改**不**再顺手改队列——翻歌单不该把正在听的东西换掉。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::engine::same_track;
use ngy_audio_engine::meta::TrackMeta;

use super::queue::track_key;
use super::view::PlayerView;

impl PlayerView {
    /// 用这批曲目换掉整条播放列表，并从 `start` 开始播。
    pub(super) fn replace_queue(
        &mut self,
        tracks: Vec<Arc<TrackMeta>>,
        start: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.queue = tracks;
        if self.queue.is_empty() {
            self.playing = None;
            self.sync_engine_queue();
            cx.notify();
            return;
        }
        self.start_playing(start.min(self.queue.len() - 1), window, cx);
    }

    /// 「播放全部」：清空播放列表，换成这张歌单的全部曲目，从第一首开始。
    ///
    /// 返回 `false` 表示这张歌单是空的，调用方不用再动别的状态。
    pub(super) fn play_all(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tracks = self.playlist_tracks();
        if tracks.is_empty() {
            self.notice = Some(("这张歌单还没有曲目".into(), Instant::now()));
            cx.notify();
            return false;
        }
        self.replace_queue(tracks, 0, window, cx);
        true
    }

    /// 「添加全部至播放列表」：把这张歌单的曲目追加到播放列表末尾。
    pub(super) fn add_all_to_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tracks = self.playlist_tracks();
        if tracks.is_empty() {
            self.notice = Some(("这张歌单还没有曲目".into(), Instant::now()));
            cx.notify();
            return;
        }
        let before = self.queue.len();
        match self.append_to_queue(tracks) {
            Some(first) => {
                let added = self.queue.len() - before;
                let text = if self.playing.is_none() {
                    // 播放列表本来是空的：顺手开播，否则「添加」看不出效果。
                    self.start_playing(first, window, cx);
                    format!("播放列表：已加入 {added} 首并开始播放")
                } else {
                    format!("已加入播放列表 {added} 首（共 {} 首）", self.queue.len())
                };
                // `start_playing` 会清掉旧提示，所以提示要在它之后写。
                self.notice = Some((text, Instant::now()));
            }
            None => {
                self.notice = Some(("这张歌单的曲目都已经在播放列表里了".into(), Instant::now()));
            }
        }
        cx.notify();
    }

    /// 「下一首播放」：把第 `index` 张歌单的曲目整段插到当前曲目后面。
    ///
    /// 和「添加到播放列表」不一样，这里允许重复——用户点「下一首播放」就是要
    /// 马上再听一遍这张表，去重会让他少听几首。歌单本身不动，也不切过去。
    pub(super) fn queue_playlist_next(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(list) = self.playlists.get(index) else {
            return;
        };
        let name = list.name.clone();
        let tracks = list.tracks.clone();
        if tracks.is_empty() {
            self.notice = Some(("这张歌单还没有曲目".into(), Instant::now()));
            cx.notify();
            return;
        }
        let count = tracks.len();
        // 插在当前曲目后面；没在播就接到末尾。
        let at = self
            .playing
            .as_ref()
            .and_then(|playing| {
                self.queue
                    .iter()
                    .position(|queued| same_track(queued, playing))
            })
            .map_or(self.queue.len(), |position| position + 1);
        self.queue.splice(at..at, tracks);

        if self.playing.is_none() {
            // 播放列表本来没在响：插完直接从头开始，否则按了像没反应。
            self.start_playing(at, window, cx);
            self.notice = Some((
                format!("播放列表：已加入「{name}」{count} 首并开始播放"),
                Instant::now(),
            ));
        } else {
            // 引擎只换队列、不动当前曲目，所以正在响的这首不会被这一下打断。
            self.sync_engine_queue();
            self.notice = Some((
                format!("已把「{name}」的 {count} 首排到当前曲目之后"),
                Instant::now(),
            ));
        }
        cx.notify();
    }

    /// 往播放列表末尾追加，跳过已经在里面的曲目。返回第一首新曲目的位置。
    pub(super) fn append_to_queue(&mut self, tracks: Vec<Arc<TrackMeta>>) -> Option<usize> {
        let mut seen: HashSet<String> = self.queue.iter().map(|track| track_key(track)).collect();
        let mut first = None;
        for track in tracks {
            if seen.insert(track_key(&track)) {
                first.get_or_insert(self.queue.len());
                self.queue.push(track);
            }
        }
        if first.is_some() {
            self.sync_engine_queue();
        }
        first
    }

    /// 从播放列表第一首开始播；队列空时返回 `false`。
    pub(super) fn play_queue_from_start(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.queue.is_empty() {
            return false;
        }
        self.start_playing(0, window, cx);
        true
    }

    /// 播放列表空了就用当前歌单装一份（只装不播）。返回是否装到了东西。
    pub(super) fn fill_queue(&mut self) -> bool {
        if !self.queue.is_empty() {
            return true;
        }
        let tracks = self.playlist_tracks();
        if tracks.is_empty() {
            return false;
        }
        self.queue = tracks;
        self.sync_engine_queue();
        true
    }

    /// 播放列表变了之后同步给引擎：正在播的那首还在里面就接着播，位置尽量不变。
    pub(super) fn sync_engine_queue(&self) {
        if let Some(player) = &self.player {
            player.set_queue(self.queue.clone());
        }
    }

    /// 播放列表里第 `position` 首的位置；没在放东西时是 `None`。
    pub(super) fn queue_position(&self) -> Option<usize> {
        let playing = self.playing.as_ref()?;
        self.queue
            .iter()
            .position(|queued| same_track(queued, playing))
    }

    /// 点播放列表里的一行：直接切到那一首，队列本身不动。
    pub(super) fn play_queue_at(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if position >= self.queue.len() {
            return;
        }
        self.start_playing(position, window, cx);
    }

    /// 清空播放列表：连引擎一起停，界面不留「什么都没在放但队列还在」的错觉。
    pub(super) fn clear_queue(&mut self, cx: &mut Context<Self>) {
        if self.queue.is_empty() {
            return;
        }
        let count = self.queue.len();
        self.queue.clear();
        self.playing = None;
        if let Some(player) = &self.player {
            player.stop();
            player.set_queue(Vec::new());
        }
        self.notice = Some((format!("已清空播放列表（{count} 首）"), Instant::now()));
        cx.notify();
    }

    /// 从播放列表里摘掉第 `position` 首。正在放的那首被摘掉时就停下。
    pub(super) fn remove_from_queue(&mut self, position: usize, cx: &mut Context<Self>) {
        if position >= self.queue.len() {
            return;
        }
        let track = self.queue.remove(position);
        if self
            .playing
            .as_ref()
            .is_some_and(|playing| same_track(playing, &track))
        {
            self.playing = None;
            if let Some(player) = &self.player {
                player.stop();
            }
        }
        self.sync_engine_queue();
        cx.notify();
    }

    /// 「收藏全部」：把播放列表里的曲目整份收进第 `list` 张歌单，跳过已有的。
    pub(super) fn collect_queue_to(&mut self, list: u64, cx: &mut Context<Self>) {
        let Some(name) = self
            .playlists
            .iter()
            .find(|playlist| playlist.id == list)
            .map(|playlist| playlist.name.clone())
        else {
            return;
        };
        let queue = self.queue.clone();
        let Some(target) = self
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == list)
        else {
            return;
        };
        let mut added = 0;
        for track in queue {
            // 同一首曲目在歌单里只留一份：收藏是「收进来」，不是「再叠一遍」。
            if target
                .tracks
                .iter()
                .any(|existing| same_track(existing, &track))
            {
                continue;
            }
            target.push_now(track);
            added += 1;
        }
        self.refresh_view();
        self.save_library();
        self.notice = Some((
            if added == 0 {
                format!("播放列表的曲目都已经在「{name}」里了")
            } else {
                format!("已把 {added} 首收藏到「{name}」")
            },
            Instant::now(),
        ));
        cx.notify();
    }

    /// 当前歌单的全部曲目，按表格现在的排序（搜索过滤不算）。
    fn playlist_tracks(&self) -> Vec<Arc<TrackMeta>> {
        self.tracks_at(&self.all_indices())
    }

    /// 真正开播：所有「从这里开始听」的路径最后都落到这里。
    pub(super) fn start_playing(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.queue.get(position).cloned() else {
            return;
        };
        // 从这一行重新开播就当换曲：旧的 A/B 点不再算数（引擎侧也会清）。
        self.reset_ab_loop();
        self.playing = Some(track.clone());
        self.scrubbing = false;
        self.seek_pending = None;
        if let Some(player) = &self.player {
            player.play(self.queue.clone(), position);
        }
        self.load_cover(&track, cx);
        // 与封面对齐：切歌的第一帧就把歌词换过来，不等引擎回报。
        self.open_lyrics(&track, cx);
        self.notice = None;
        self.progress.update(cx, |state, cx| {
            state.set_value(0.0, window, cx);
        });
        cx.notify();
    }
}
