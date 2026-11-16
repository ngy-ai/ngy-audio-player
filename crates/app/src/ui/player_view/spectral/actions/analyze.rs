//! 分析：起一轮、收结果、换精度。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gpui_kit::*;

use ngy_audio_engine::spectral::{self, EditSet, Mask, SpectralConfig};

use super::super::{SpectralPanel, fresh_notice};

impl SpectralPanel {
    /// 起一轮分析。上一轮先取消 —— 两个分析同时往同一个面板写结果没有意义。
    pub(in crate::ui::player_view) fn start_analysis(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.progress = Arc::new(AtomicU32::new(0));
        self.shown_progress = 0;
        self.loading = true;
        self.error = None;
        self.spectrogram = None;
        self.mask = Mask::new(0, 1);
        self.history.clear();
        self.redo.clear();
        self.base = None;
        self.base_key = None;
        self.image = None;
        self.image_key = None;
        cx.notify();

        let cancel = self.cancel.clone();
        let progress = self.progress.clone();
        let path = self.track.path.clone();
        let window = self.track.window;
        let duration = self.track.duration;
        let config = self.config;

        let task = cx.background_executor().spawn(async move {
            spectral::analyze(&path, window, duration, config, &cancel, &progress)
        });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| panel.finish_analysis(result, cx));
        })
        .detach();
    }

    fn finish_analysis(
        &mut self,
        result: anyhow::Result<spectral::Spectrogram>,
        cx: &mut Context<Self>,
    ) {
        self.loading = false;
        match result {
            Ok(spectrogram) => {
                let rate = spectrogram.grid.rate;
                if self.edits.is_empty() {
                    let origin = self
                        .track
                        .window
                        .map(|window| window.start)
                        .unwrap_or_default();
                    self.edits = EditSet::new(origin, rate);
                }
                self.adopt(spectrogram);
                self.notice = Some(fresh_notice(format!(
                    "已分析：{} 帧 × {} 个频段",
                    self.grid().map(|grid| grid.frames).unwrap_or(0),
                    self.grid().map(|grid| grid.bins()).unwrap_or(0),
                )));
            }
            Err(error) => {
                let text = format!("{error:#}");
                if !text.contains("取消") {
                    self.error = Some(text);
                }
            }
        }
        cx.notify();
    }

    /// 换分析精度：分辨率变了，蒙版得重涂，编辑结果不受影响。
    pub(in crate::ui::player_view) fn set_config(
        &mut self,
        config: SpectralConfig,
        cx: &mut Context<Self>,
    ) {
        if self.config == config || self.loading {
            return;
        }
        self.config = config;
        let kept = self.edits.len();
        self.start_analysis(cx);
        if kept > 0 {
            self.notice = Some(fresh_notice(format!("已重新分析；{kept} 处修复结果保留")));
        }
    }
}
