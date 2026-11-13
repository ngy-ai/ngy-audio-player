//! 系统 / 命令行交进来的文件（双击、文件关联、`ngy-audio-player a.mp3`）。
//!
//! 它们只进播放列表，不进「我的歌单」：曲库是用户自己攒的东西，一次双击不该在
//! 里面留下一条临时列表。进程退出后这些曲目也就没了。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::cue;
use ngy_audio_engine::format;
use ngy_audio_engine::meta::TrackMeta;

use super::view::PlayerView;

impl PlayerView {
    /// 双击文件 / 资源管理器交过来的路径：接在播放列表末尾，并立刻播这批的第一首。
    ///
    /// 追加而不是替换：打开一个文件不该把正在听的那条队列冲掉。
    pub(super) fn open_external(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // .cue 是分轨表而不是音频文件：展开它要读整轨标签，只能放后台。
        let (cues, audio): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|path| cue::is_cue_path(path));
        let had_cues = !cues.is_empty();
        if had_cues {
            self.open_external_cues(cues, window, cx);
        }

        let mut paths: Vec<PathBuf> = audio
            .into_iter()
            .filter(|path| format::is_audio_path(path))
            .collect();
        paths.sort();
        paths.dedup();
        if paths.is_empty() {
            // 整批都是 cue 时由 `open_external_cues` 自己报「没有可用的分轨」。
            if !had_cues {
                self.notice = Some(("这些文件不是支持的音频格式".into(), Instant::now()));
                cx.notify();
            }
            return;
        }

        // 先落占位曲目：文件名立刻出现在播放列表里，标题和时长晚几百毫秒补。
        let placeholders: Vec<Arc<TrackMeta>> = paths
            .iter()
            .map(|path| Arc::new(TrackMeta::placeholder(path)))
            .collect();
        self.play_external(placeholders, window, cx);
        self.probe_queue(paths.into_iter().map(|path| (path, None)).collect(), cx);
    }

    /// CUE 分轨表：展开后同样是「只进播放列表」。
    fn open_external_cues(
        &mut self,
        cues: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.expand_cues_then(cues, window, cx, |this, tracks, window, cx| {
            if tracks.is_empty() {
                this.notice = Some(("这张 cue 里没有可用的分轨".into(), Instant::now()));
                cx.notify();
                return;
            }
            let tracks = tracks.into_iter().map(Arc::new).collect();
            this.play_external(tracks, window, cx);
        });
    }

    /// 把这批曲目接进播放列表并从第一首开始播，视线同时带到「正在播放」：
    /// 中间那块停着的还是上一张歌单，不切过去就看不出刚打开的是哪一首。
    fn play_external(
        &mut self,
        tracks: Vec<Arc<TrackMeta>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(position) = self.enqueue_fresh(&tracks) else {
            return;
        };
        self.now_playing_open = true;
        self.start_playing(position, window, cx);
    }
}
