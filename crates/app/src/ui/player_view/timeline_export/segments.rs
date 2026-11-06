//! 「按标记分段导出…」：弹框挑目录和格式，后台逐段写出。
//!
//! 和整份导出共用一个 `RenderJob`（进度 + 取消）；差别只是这次会写出多个文件，
//! 所以提示里给出段数和目标目录，而不是单文件名。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gpui_kit::*;

use ngy_audio_engine::export::ExportFormat;
use ngy_daw::engine::{RenderOptions, SegmentOptions, render_segments, segment_plan};

use super::super::view::PlayerView;
use super::job::RenderJob;
use super::paths::{normalize_target, safe_name};

impl PlayerView {
    pub(in crate::ui::player_view) fn render_segments_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open.is_some() {
            return;
        }
        if self.render_job.is_some() {
            self.export_notice("已经在导出了，等它跑完".into());
            cx.notify();
            return;
        }
        if segment_plan(&self.project, self.export_segment_head).is_empty() {
            self.export_notice("没有可导出的分段：先在时间线上打几个标记，或勾选包含头部".into());
            cx.notify();
            return;
        }

        self.dialog_open = Some("分段导出");
        // 文件名只是保存框的默认值：分段导出只取它的目录和扩展名，
        // 每段的名字由标记名决定。
        let suggested = format!("{}_分段.wav", safe_name(&self.project.name));
        let directory = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new().set_title("分段导出：选目标目录与格式");
                    for format in ExportFormat::ALL.iter().filter(|format| format.available()) {
                        dialog = dialog.add_filter(format.label(), &[format.extension()]);
                    }
                    let mut dialog = dialog.set_file_name(suggested);
                    if let Some(directory) = directory {
                        dialog = dialog.set_directory(directory);
                    }
                    dialog.save_file()
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                if let Some(path) = picked {
                    this.start_segment_render(path, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_segment_render(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (path, format) = normalize_target(path);
        if !format.available() {
            self.export_notice(format!(
                "导出 {} 需要 ffmpeg 带 {} 编码器；没装时只能导出 WAV",
                format.label(),
                format.encoder().unwrap_or("对应")
            ));
            return;
        }
        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        // 预设在这里只提供归一化 / 位深 / 抖动 / 码率：分段导出一次写多个文件，
        // 格式仍由保存框决定，免得改了扩展名又和选的过滤器对不上。
        let preset = self.render_preset.apply(RenderOptions {
            format,
            ..Default::default()
        });
        let options = SegmentOptions {
            format,
            depth: preset.depth,
            dither: preset.dither,
            bitrate_kbps: preset.bitrate_kbps,
            normalize: preset.normalize,
            include_head: self.export_segment_head,
        };
        let project = self.project.clone();
        let job = RenderJob {
            progress: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let progress = job.progress.clone();
        let cancel = job.cancel.clone();
        let cancelled = cancel.clone();
        self.render_job = Some(job);

        let target_dir = directory.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    render_segments(&project, &target_dir, options, &cancel, |value| {
                        progress.store(value.to_bits(), Ordering::Relaxed);
                    })
                    .map(|files| (files.len(), files.into_iter().next()))
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.render_job = None;
                let text = match result {
                    Ok((count, first)) => {
                        this.last_export = first;
                        // 两种策略的时间成本差很多，如实说清楚。
                        let strategy = if format == ExportFormat::Wav {
                            "整条混一次再切"
                        } else {
                            "逐段重编码，耗时较长"
                        };
                        format!(
                            "已导出 {count} 段到 {}（{}，{strategy}）",
                            directory.display(),
                            format.label()
                        )
                    }
                    Err(_) if cancelled.load(Ordering::Relaxed) => "已取消分段导出".to_string(),
                    Err(error) => format!("分段导出失败：{error:#}"),
                };
                this.export_notice(text);
                cx.notify();
            });
        })
        .detach();
    }
}
