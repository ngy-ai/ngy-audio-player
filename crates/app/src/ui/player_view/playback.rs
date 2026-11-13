//! 播放动作：开始播某一行、上一首 / 下一首、暂停、相对 seek，以及封面跟着换。

use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::meta::{CoverArt, TrackMeta};

use crate::ui::cover;

use super::seek::seek_target_seconds;
use super::timeline::ViewMode;
use super::view::PlayerView;

impl PlayerView {
    /// 播第 `position` 行（可见顺序）。
    ///
    /// 点歌单里的一行 = 拿这张歌单当播放列表：队列换成整张歌单（按当前排序，
    /// 不受搜索过滤影响），从这首开始播。
    pub(super) fn play_position(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.view.get(position).copied() else {
            return;
        };
        let order = self.all_indices();
        let Some(start) = order.iter().position(|item| *item == index) else {
            return;
        };
        let tracks = self.tracks_at(&order);
        self.replace_queue(tracks, start, window, cx);
    }

    /// 播「真实下标」为 `index` 的那首（命令行、拖放、cue 导入用）。
    pub(super) fn play_index(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(position) = self.view.iter().position(|item| *item == index) {
            self.play_position(position, window, cx);
        }
    }

    pub(super) fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        // 还没开始播时按「下一首」就是从头开始，按「上一首」从末尾开始。
        // 播放列表空的话先拿当前歌单装一份，否则按了没反应。
        if self.playing.is_none() {
            if !self.fill_queue() {
                return;
            }
            let position = if delta < 0 { self.queue.len() - 1 } else { 0 };
            self.start_playing(position, window, cx);
            return;
        }
        let Some(player) = &self.player else {
            return;
        };
        self.scrubbing = false;
        self.seek_pending = None;
        if delta < 0 {
            player.prev();
        } else {
            player.next();
        }
        cx.notify();
    }

    /// 播放 / 暂停。
    ///
    /// 还没有当前曲目时（刚打开、或者正在播的那首刚被删掉），引擎里只有队列、
    /// 没有装载任何东西，`toggle_pause` 会静默地什么都不做；这时从播放列表的
    /// 第一首开始，点播放才有反应。
    pub(super) fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.playing.is_none() {
            if !self.fill_queue() {
                self.notice = Some((
                    "播放列表还是空的：先在歌单里点一首，或者按「播放全部」".into(),
                    Instant::now(),
                ));
                cx.notify();
                return;
            }
            self.play_queue_from_start(window, cx);
            return;
        }
        if let Some(player) = &self.player {
            player.toggle_pause();
            cx.notify();
        }
    }

    pub(super) fn seek_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        if self.mode == ViewMode::Timeline {
            self.daw_seek_by(delta, cx);
            return;
        }
        let Some(position) = self.snapshot.as_ref().map(|snapshot| snapshot.position) else {
            return;
        };
        self.seek_to(position + delta, cx);
    }

    /// 跳到指定秒数。相对 seek 与「点歌词跳转」都走这里，避免两条路径行为不一致。
    ///
    /// 返回是否真的发出了 seek；不能 seek 时（没曲目、时长为 0）调用方不用再改别的状态。
    pub(super) fn seek_to(&mut self, target: f64, cx: &mut Context<Self>) -> bool {
        if !self.can_seek() {
            return false;
        }
        let Some(duration) = self.snapshot.as_ref().map(|snapshot| snapshot.duration) else {
            return false;
        };
        let Some(player) = &self.player else {
            return false;
        };
        let target = seek_target_seconds(target, duration);
        player.seek(target);
        self.seek_pending = Some((target, Instant::now()));
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.position = target;
        }
        cx.notify();
        true
    }

    pub(super) fn load_cover(&mut self, track: &TrackMeta, cx: &mut Context<Self>) {
        if self.cover_for.as_ref() == Some(&track.path) {
            return;
        }
        self.cover_for = Some(track.path.clone());
        self.cover = None;

        let Some(CoverArt { bytes, .. }) = track.cover.clone() else {
            cx.notify();
            return;
        };

        // 解码一张 1000×1000 的 JPEG 大约几毫秒，但列表切换时不该卡住 UI 线程。
        let task = cx
            .background_executor()
            .spawn(async move { cover::decode(&bytes, 640) });
        cx.spawn(async move |this, cx| {
            let decoded = task.await;
            let _ = this.update(cx, |this, cx| {
                this.cover = decoded;
                cx.notify();
            });
        })
        .detach();
    }
}
