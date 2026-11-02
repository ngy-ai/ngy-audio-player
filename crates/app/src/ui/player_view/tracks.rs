//! 列表行上的动作：移除、定位文件、跨列表添加 / 移动、拖动换序。

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::engine::same_track;
use ngy_audio_engine::meta::TrackMeta;

use crate::shell;

use super::view::PlayerView;

impl PlayerView {
    /// 从当前列表移除一行；移掉的正是正在播的那首就停下，
    /// 免得界面已经没这首歌、引擎还在出声。
    pub(super) fn remove_track(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(track) = self.active_tracks().get(index).cloned() else {
            return;
        };
        self.playlists[self.active].tracks.remove(index);
        self.sync_queue();
        if self
            .playing
            .as_ref()
            .is_some_and(|playing| same_track(playing, &track))
        {
            self.playing = None;
            self.cover = None;
            self.cover_for = None;
            // 曲目都删掉了，歌词也不能留在屏幕上。
            self.clear_lyrics();
            if let Some(player) = &self.player {
                player.stop();
            }
        }
        self.save_library();
        cx.notify();
    }

    pub(super) fn remove_current(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.current_index() {
            self.remove_track(index, cx);
        }
    }

    /// 在文件管理器里定位某一首（Windows 上是「打开所在文件夹并选中」）。
    pub(super) fn reveal_track(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(track) = self.active_tracks().get(index) else {
            return;
        };
        if let Err(error) = shell::reveal(&track.path) {
            self.notice = Some((format!("定位文件失败：{error:#}"), Instant::now()));
            cx.notify();
        }
    }

    /// 往另一个列表里追加一首；返回 `(列表名, 那边本来就有这首吗)`。
    ///
    /// 返回 `None` 表示列表已经不存在了（菜单弹出后才被删掉），调用方什么也不用做。
    fn push_to_playlist(&mut self, list_id: u64, track: &Arc<TrackMeta>) -> Option<(String, bool)> {
        let target = self.playlists.iter_mut().find(|list| list.id == list_id)?;
        let duplicated = target
            .tracks
            .iter()
            .any(|existing| same_track(existing, track));
        if !duplicated {
            target.tracks.push(track.clone());
        }
        Some((target.name.clone(), duplicated))
    }

    /// 复制一份到别的列表。当前列表不动，所以播放队列也不用同步。
    pub(super) fn add_track_to_playlist(
        &mut self,
        index: usize,
        list_id: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.active_tracks().get(index).cloned() else {
            return;
        };
        let Some((name, duplicated)) = self.push_to_playlist(list_id, &track) else {
            return;
        };
        if duplicated {
            self.notice = Some((format!("「{name}」里已经有这首了"), Instant::now()));
            cx.notify();
            return;
        }
        self.save_library();
        self.notice = Some((format!("已添加到「{name}」"), Instant::now()));
        cx.notify();
    }

    /// 挪到别的列表：目标先拿到这一首，再从当前列表删掉。
    ///
    /// 播放不跟着中断：歌只是换了张列表，正在响的这首让它播完。
    pub(super) fn move_track_to_playlist(
        &mut self,
        index: usize,
        list_id: u64,
        cx: &mut Context<Self>,
    ) {
        if self.playlists[self.active].id == list_id {
            return;
        }
        let Some(track) = self.active_tracks().get(index).cloned() else {
            return;
        };
        let Some((name, duplicated)) = self.push_to_playlist(list_id, &track) else {
            return;
        };
        self.playlists[self.active].tracks.remove(index);
        self.sync_queue();
        self.save_library();
        let text = if duplicated {
            format!("已移到「{name}」；那边本来就有这首，没有重复添加")
        } else {
            format!("已移到「{name}」")
        };
        self.notice = Some((text, Instant::now()));
        cx.notify();
    }

    /// 把第 `from` 行搬到 `to` 的位置（拖动排序）。
    pub(super) fn move_track_to(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let tracks = &mut self.playlists[self.active].tracks;
        if from >= tracks.len() || to >= tracks.len() || from == to {
            return;
        }
        let track = tracks.remove(from);
        tracks.insert(to, track);
        self.sync_queue();
        self.save_library();
        cx.notify();
    }
}
