//! 菜单入口与收尾：整理待转列表、开面板、在 `tick` 里补一条完成提示。

use std::path::Path;
use std::time::Instant;

use gpui_kit::component::*;
use gpui_kit::*;

use ngy_audio_engine::convert::Source;
use ngy_audio_engine::meta::TrackMeta;

use super::super::view::PlayerView;
use super::panel::Converter;

impl PlayerView {
    /// 文件菜单的「格式转换…」。
    pub(in crate::ui::player_view) fn open_convert_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.playing.as_ref().map(|track| source_of(track));
        let all: Vec<Source> = self
            .active_tracks()
            .iter()
            .map(|track| source_of(track))
            .collect();
        // 默认输出到源文件旁边：最符合「转完就在手边」的预期。
        let dir = current
            .as_ref()
            .or_else(|| all.first())
            .and_then(|source| source.path.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

        let view = cx.entity().downgrade();
        let panel = cx.new(|_| Converter::new(view, current, all, dir));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .close_button(true)
                .title("格式转换")
                .ok_text("关闭")
                .child(panel.clone())
        });
    }

    /// 每次 `tick` 看一眼转换是否结束：结束就在主窗口留一条提示。
    pub(in crate::ui::player_view) fn poll_conversion(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.convert_job.clone() else {
            return;
        };
        let state = job.snapshot();
        if !state.finished {
            return;
        }
        self.convert_job = None;
        self.notice = Some((state.summary(), Instant::now()));
        cx.notify();
    }
}

/// 曲目 → 待转文件。整轨用文件名，分轨用 CUE 里的标题。
fn source_of(track: &TrackMeta) -> Source {
    let name = if track.window.is_some() {
        track.title.clone()
    } else {
        String::new()
    };
    Source::new(&track.path, track.window, name, track.duration)
}
