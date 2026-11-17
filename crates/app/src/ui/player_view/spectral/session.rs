//! 面板与视图之间的接线：打开 / 关闭、编辑结果的按曲缓存、撤销转发与定时轮询。

use std::sync::atomic::Ordering;
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::spectral::EditSet;

use super::super::view::PlayerView;
use super::panel::SpectralPanel;
use super::types::SPECTRAL_CACHE;

impl PlayerView {
    /// 打开频谱修复视图。没有正在播放的曲目时，用列表里选中的那首。
    pub(in crate::ui::player_view) fn open_spectral(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let track = self.playing.clone().or_else(|| {
            self.current_index()
                .and_then(|index| self.active_tracks().get(index).cloned())
        });
        let Some(track) = track else {
            self.notice = Some((
                "先播放或选中一首曲目，再打开频谱修复".into(),
                Instant::now(),
            ));
            cx.notify();
            return;
        };

        // 试听副本换不回列表就丢掉，别带着它进编辑器。
        self.stop_preview(cx);
        // 已经开着的面板（可能是另一首）先把成果收起来，再换新的。
        self.remember_spectral_edits(cx);
        // 从时间线切过来时要顺手关掉混音器的输出，这条路径统一交给 set_view_mode。
        self.set_view_mode(super::super::timeline::ViewMode::Spectral, window, cx);

        let key = super::super::queue::track_key(&track);
        let restored = self.recall_spectral_edits(&key);
        let view = cx.entity().downgrade();
        let panel = cx.new(|cx| SpectralPanel::new(view, track, cx));
        if let Some(edits) = restored {
            // 同一首重新打开：上次修到哪就从哪接着来，不用重做。
            panel.update(cx, |panel, _| panel.edits = edits);
        }
        self.spectral = Some(panel.clone());

        // 分析整条曲目要解码 + 做几万次 FFT，只能放后台。
        panel.update(cx, |panel, cx| panel.start_analysis(cx));
        cx.notify();
    }

    /// 关掉频谱视图，回到播放列表。
    pub(in crate::ui::player_view) fn close_spectral(&mut self, cx: &mut Context<Self>) {
        self.stop_preview(cx);
        self.remember_spectral_edits(cx);
        self.spectral = None;
        self.mode = super::super::timeline::ViewMode::Player;
        cx.notify();
    }

    /// 把面板里的编辑层存进曲目缓存。切视图、关面板、换一首之前都要先叫一次。
    pub(in crate::ui::player_view) fn remember_spectral_edits(&mut self, cx: &Context<Self>) {
        let Some(panel) = self.spectral.clone() else {
            return;
        };
        let (key, edits) = {
            let panel = panel.read(cx);
            (
                super::super::queue::track_key(&panel.track),
                panel.edits.clone(),
            )
        };
        // 同一首先去掉旧的再追加，就变成了「最近用的在末尾」。
        self.spectral_edits.retain(|(old, _)| old != &key);
        if !edits.is_empty() {
            self.spectral_edits.push((key, edits));
        }
        // 一段修复可能几 MB，只留最近几首。
        while self.spectral_edits.len() > SPECTRAL_CACHE {
            self.spectral_edits.remove(0);
        }
    }

    fn recall_spectral_edits(&self, key: &str) -> Option<EditSet> {
        self.spectral_edits
            .iter()
            .find(|(old, _)| old == key)
            .map(|(_, edits)| edits.clone())
    }

    /// 频谱视图的撤销 / 重做转发给面板（快捷键走这里）。
    pub(in crate::ui::player_view) fn spectral_undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        let Some(panel) = self.spectral.clone() else {
            return;
        };
        panel.update(cx, |panel, cx| {
            if redo {
                panel.redo(cx);
            } else {
                panel.undo(cx);
            }
        });
    }

    /// 频谱视图的定时轮询：分析进度变了才重绘。
    pub(in crate::ui::player_view) fn poll_spectral(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.spectral.clone() else {
            return;
        };
        panel.update(cx, |panel, cx| panel.poll(cx));
    }
}

impl SpectralPanel {
    /// 面板的定时轮询。只看两件事：分析进度、画布尺寸 —— 两者都得等布局或后台
    /// 线程产生变化，而它们没法直接 `notify` 到实体上。
    pub(in crate::ui::player_view) fn poll(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        if self.loading {
            let progress = self.progress.load(Ordering::Relaxed);
            if progress != self.shown_progress {
                self.shown_progress = progress;
                dirty = true;
            }
        }
        let (_, _, width, height) = self.bounds.get();
        if (width, height) != self.drawn_size {
            self.drawn_size = (width, height);
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
    }
}
