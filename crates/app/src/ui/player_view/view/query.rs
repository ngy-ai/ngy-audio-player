//! 视图上的几个纯查询：当前列表、正在播放的下标、进度条能不能拖。
//!
//! 都是只读的小函数，放在这里免得把它们和字段定义混在同一个文件里。

use std::sync::Arc;

use ngy_audio_engine::engine::same_track;
use ngy_audio_engine::meta::TrackMeta;

use super::super::seek::snapshot_can_seek;
use super::state::PlayerView;

impl PlayerView {
    pub(in crate::ui::player_view) fn active_tracks(&self) -> &[Arc<TrackMeta>] {
        self.playlists
            .get(self.active)
            .map(|playlist| playlist.tracks.as_slice())
            .unwrap_or(&[])
    }

    /// 正在播放的曲目在当前列表里的位置。不在当前列表（例如刚切到别的列表）就是 `None`。
    pub(in crate::ui::player_view) fn current_index(&self) -> Option<usize> {
        let playing = self.playing.as_ref()?;
        self.active_tracks()
            .iter()
            .position(|track| same_track(track, playing))
    }

    /// 进度条能不能拖动：得真有一首曲子装进了解码器，而且知道总时长。
    ///
    /// 播完（`Ended`）仍算「可以拖」：引擎会把会话重新开起来，用户拖着回到中间
    /// 是合理操作。`Idle` / `Loading` / `Failed` 时没得可 seek，直接把滑块置灰。
    pub(in crate::ui::player_view) fn can_seek(&self) -> bool {
        snapshot_can_seek(self.snapshot.as_ref())
    }
}
