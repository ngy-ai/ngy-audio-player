//! 导出：单曲按选区导、批量按整首导；两者都先弹文件框，再在后台解码写盘。

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::export::{self, ExportFormat, ExportPlan};
use ngy_audio_engine::meta::{TimeWindow, TrackMeta};

use super::panel::{EditorPanel, value_of};

impl EditorPanel {
    /// 导出：先弹保存框，再在后台解码写文件。
    pub(super) fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let (start, end) = self.selection(cx);
        if end - start < 0.02 {
            self.notice = Some(("选区太短了，至少 20 毫秒".into(), Instant::now()));
            cx.notify();
            return;
        }

        let plan = ExportPlan {
            source: self.track.path.clone(),
            window: self.window_for(start, end),
            duration: self.track.duration,
            gain_db: value_of(&self.gain, cx),
            fade_in: value_of(&self.fade_in, cx),
            fade_out: value_of(&self.fade_out, cx),
            normalize: self.normalize,
            target_peak_db: -1.0,
            format: self.format,
            output: PathBuf::new(),
            edits: Default::default(),
        };
        let suggested = suggested_name(&self.track, start, end, self.format);
        let format = self.format;

        self.exporting = true;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            rfd::FileDialog::new()
                .set_file_name(suggested)
                .add_filter(format.label(), &[format.extension()])
                .save_file()
        });

        cx.spawn_in(window, async move |panel, cx| {
            let Some(path) = task.await else {
                let _ = panel.update_in(cx, |panel, _, cx| {
                    panel.exporting = false;
                    cx.notify();
                });
                return;
            };
            let plan = ExportPlan {
                output: path.clone(),
                ..plan
            };
            let write = cx
                .background_executor()
                .spawn(async move { export::export(&plan, &AtomicBool::new(false), |_| {}) });
            let result = write.await;
            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.exporting = false;
                panel.notice = Some(match result {
                    Ok(()) => (format!("已导出：{}", path.display()), Instant::now()),
                    Err(error) => (format!("导出失败：{error:#}"), Instant::now()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// 批量导出：整张列表按当前增益 / 归一化设置各导一份 WAV。
    ///
    /// 批量不做淡入淡出、也不套选区——整首整首地处理，结果才好预期。
    pub(super) fn export_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let tracks = view.update(cx, |view, _| view.active_tracks().to_vec());
        if tracks.is_empty() {
            self.notice = Some(("当前列表是空的".into(), Instant::now()));
            cx.notify();
            return;
        }

        let gain_db = value_of(&self.gain, cx);
        let normalize = self.normalize;
        let format = self.format;
        self.exporting = true;
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { rfd::FileDialog::new().pick_folder() });

        cx.spawn_in(window, async move |panel, cx| {
            let Some(folder) = task.await else {
                let _ = panel.update_in(cx, |panel, _, cx| {
                    panel.exporting = false;
                    cx.notify();
                });
                return;
            };

            let mut done = 0usize;
            let mut failures = Vec::new();
            for (index, track) in tracks.into_iter().enumerate() {
                let plan = ExportPlan {
                    source: track.path.clone(),
                    window: track.window,
                    duration: track.duration,
                    gain_db,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    normalize,
                    target_peak_db: -1.0,
                    format,
                    output: folder.join(format!(
                        "{:02} {}.{}",
                        index + 1,
                        safe_stem(&track),
                        format.extension()
                    )),
                    edits: Default::default(),
                };
                let write = cx
                    .background_executor()
                    .spawn(async move { export::export(&plan, &AtomicBool::new(false), |_| {}) });
                match write.await {
                    Ok(()) => done += 1,
                    Err(error) => failures.push(format!("{}{error:#}", track.title)),
                }
            }

            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.exporting = false;
                let text = if failures.is_empty() {
                    format!("已导出 {done} 首到 {}", folder.display())
                } else {
                    format!(
                        "导出 {done} 首，失败 {} 首：{}",
                        failures.len(),
                        failures.join("；")
                    )
                };
                panel.notice = Some((text, Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    /// 选区就是导出窗口；整首导出时不带窗口，省一层时间换算。
    fn window_for(&self, start: f32, end: f32) -> Option<TimeWindow> {
        let duration = self.duration();
        if start <= 0.001 && end >= duration - 0.001 {
            return None;
        }
        Some(TimeWindow {
            start: std::time::Duration::from_secs_f32(start.max(0.0)),
            end: std::time::Duration::from_secs_f32(end.clamp(0.0, duration)),
        })
    }
}

/// 批量导出用的文件名：标题优先，去掉 Windows 不认的字符。
fn safe_stem(track: &TrackMeta) -> String {
    let raw = if track.title.is_empty() {
        track
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("track")
            .to_string()
    } else {
        track.title.clone()
    };
    raw.chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// 默认文件名：原文件名 + 选区时间，避免导完覆盖原曲。
fn suggested_name(track: &TrackMeta, start: f32, end: f32, format: ExportFormat) -> String {
    let stem = track
        .path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("export");
    format!("{stem} {start:.2}-{end:.2}.{}", format.extension())
}
