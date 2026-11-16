//! 导出处理后的整轨。只出 WAV：无损，不会有第二次编码把修好的细节磨掉。

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use gpui_kit::*;

use ngy_audio_engine::export::{self, ExportFormat, ExportPlan};

use super::super::{SpectralPanel, fresh_notice};
use super::paths::file_stem;

impl SpectralPanel {
    /// 导出处理后的整轨（WAV：无损，不会有第二次编码把修好的细节磨掉）。
    pub(in crate::ui::player_view) fn export(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        if self.edits.is_empty() {
            self.notice = Some(fresh_notice("还没有修复结果"));
            cx.notify();
            return;
        }

        let plan = ExportPlan {
            source: self.track.path.clone(),
            window: self.track.window,
            duration: self.track.duration,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            normalize: false,
            target_peak_db: -1.0,
            format: ExportFormat::Wav,
            output: PathBuf::new(),
            edits: self.edits.clone(),
        };
        let name = format!("{}（频谱修复）.wav", file_stem(&self.track));

        self.working = true;
        cx.notify();
        let dialog = cx.background_executor().spawn(async move {
            rfd::FileDialog::new()
                .set_file_name(name)
                .add_filter("WAV", &["wav"])
                .save_file()
        });
        cx.spawn_in(window, async move |panel, cx| {
            let Some(output) = dialog.await else {
                let _ = panel.update_in(cx, |panel, _, cx| {
                    panel.working = false;
                    cx.notify();
                });
                return;
            };
            let plan = ExportPlan {
                output: output.clone(),
                ..plan
            };
            let write = cx
                .background_executor()
                .spawn(async move { export::export(&plan, &AtomicBool::new(false), |_| {}) });
            let result = write.await;
            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.working = false;
                panel.notice = Some(match result {
                    Ok(()) => fresh_notice(format!("已导出：{}", output.display())),
                    Err(error) => fresh_notice(format!("导出失败：{error:#}")),
                });
                cx.notify();
            });
        })
        .detach();
    }
}
