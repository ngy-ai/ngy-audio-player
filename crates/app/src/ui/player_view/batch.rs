//! 批量操作：多选几首曲目，一次性从歌单移除或者加进播放列表。
//!
//! 选择结果存的是**真实下标**（`tracks` 的下标），不是行号：多选期间列表
//! 可能因为删歌而变短，行号会串，真实下标不会。

use std::time::Instant;

use gpui_kit::*;

use super::view::PlayerView;

impl PlayerView {
    /// 进入多选模式，选择清空。
    pub(super) fn start_batch(&mut self, cx: &mut Context<Self>) {
        self.batch = Some(Default::default());
        cx.notify();
    }

    pub(super) fn end_batch(&mut self, cx: &mut Context<Self>) {
        if self.batch.take().is_some() {
            cx.notify();
        }
    }

    /// 多选模式下点一行：切换它的选中状态。
    pub(super) fn toggle_batch(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(batch) = &mut self.batch else {
            return;
        };
        if !batch.remove(&index) {
            batch.insert(index);
        }
        cx.notify();
    }

    pub(super) fn batch_len(&self) -> usize {
        self.batch.as_ref().map_or(0, |selected| selected.len())
    }

    /// 「全选」：已经全选就变成全不选，省一个按钮。
    pub(super) fn batch_toggle_all(&mut self, cx: &mut Context<Self>) {
        let total = self.active_tracks().len();
        let Some(batch) = &mut self.batch else {
            return;
        };
        if batch.len() == total {
            batch.clear();
        } else {
            *batch = (0..total).collect();
        }
        cx.notify();
    }

    /// 把选中的曲目从歌单移除（磁盘文件不动），做完退出多选。
    pub(super) fn batch_remove(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = self.batch.take() else {
            return;
        };
        if selected.is_empty() {
            self.batch = Some(selected);
            self.notice = Some(("还没选中曲目".into(), Instant::now()));
            cx.notify();
            return;
        }
        let count = selected.len();
        let removed: Vec<_> = {
            let tracks = self.active_tracks();
            selected
                .iter()
                .filter_map(|index| tracks.get(*index).cloned())
                .collect()
        };
        // 从后往前删：前面的下标不会因为后面的删除而失效。
        for index in selected.iter().rev() {
            self.playlists[self.active].remove_at(*index);
        }
        self.refresh_view();
        self.save_library();
        for track in &removed {
            self.forget_track(track);
        }
        self.notice = Some((format!("已从歌单移除 {count} 首"), Instant::now()));
        cx.notify();
    }

    /// 把选中的曲目追加到播放列表末尾，做完退出多选。
    pub(super) fn batch_add_to_queue(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = self.batch.take() else {
            return;
        };
        if selected.is_empty() {
            self.batch = Some(selected);
            self.notice = Some(("还没选中曲目".into(), Instant::now()));
            cx.notify();
            return;
        }
        // 按表格里的显示顺序加进去，而不是点选的先后。
        let chosen: Vec<usize> = self
            .all_indices()
            .into_iter()
            .filter(|index| selected.contains(index))
            .collect();
        let count = chosen.len();
        let tracks = self.tracks_at(&chosen);
        let text = match self.append_to_queue(tracks) {
            Some(_) => format!("已把 {count} 首加入播放列表（共 {} 首）", self.queue.len()),
            None => "选中的曲目都已经在播放列表里了".to_string(),
        };
        self.notice = Some((text, Instant::now()));
        cx.notify();
    }
}
