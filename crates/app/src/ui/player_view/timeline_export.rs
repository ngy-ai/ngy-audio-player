//! 工程导出：把整条时间线离线混成一个 WAV。
//!
//! 离线渲染不经过输出设备，比实时快得多；混音器与实时播放共用同一套，
//! 所以导出的就是播放时听到的。渲染本身在 `ngy_daw::engine::render_wav`，
//! 边算边写盘、中途失败会删掉半截文件。
//!
//! 进度与取消靠两个原子量：后台线程只管往里写，界面每帧去读，
//! 不为一个百分比加锁。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::export::ExportFormat;

use super::timeline::ViewMode;
use super::view::PlayerView;

/// 一次正在跑的导出。
pub(super) struct RenderJob {
    /// 0..1 的进度，`f32` 借用 `to_bits` 塞进 `AtomicU32`。
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
}

impl RenderJob {
    pub(super) fn percent(&self) -> f32 {
        f32::from_bits(self.progress.load(Ordering::Relaxed))
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl PlayerView {
    /// 「导出工程…」：先弹保存框，再在后台离线渲染。
    pub(super) fn render_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        if self.render_job.is_some() {
            self.export_notice("已经在导出了，等它跑完".into());
            cx.notify();
            return;
        }
        if self.project.length() == 0 {
            self.export_notice("工程里还没有片段，没有可导出的内容".into());
            cx.notify();
            return;
        }

        self.dialog_open = Some("导出工程");
        let suggested = format!("{}.wav", safe_name(&self.project.name));
        let directory = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("导出工程")
                        .add_filter("WAV（无损）", &["wav"])
                        .add_filter("FLAC", &["flac"])
                        .add_filter("MP3", &["mp3"])
                        .add_filter("OGG", &["ogg"])
                        .set_file_name(suggested);
                    if let Some(directory) = directory {
                        dialog = dialog.set_directory(directory);
                    }
                    dialog.save_file()
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                if let Some(path) = picked {
                    this.start_render(path, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 取消正在跑的导出。渲染会在下一块停下并删掉半截文件。
    pub(super) fn cancel_render(&mut self, cx: &mut Context<Self>) {
        let Some(job) = &self.render_job else {
            return;
        };
        job.cancel();
        self.export_notice("正在取消导出…".into());
        cx.notify();
    }

    fn start_render(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // 保存框里可能没写扩展名，也可能写了个不认识的：一律按 WAV 收尾。
        let (path, format) = normalize_target(path);
        if !format.available() {
            self.export_notice(format!(
                "导出 {} 需要 ffmpeg 带 {} 编码器；没装时只能导出 WAV",
                format.label(),
                format.encoder().unwrap_or("对应")
            ));
            return;
        }

        let project = self.project.clone();
        let job = RenderJob {
            progress: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let progress = job.progress.clone();
        let cancel = job.cancel.clone();
        // 结果回来时区分「取消」和「失败」：两条路都是 `Err`。
        let cancelled = cancel.clone();
        self.render_job = Some(job);

        cx.spawn_in(window, async move |this, cx| {
            let written = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    ngy_daw::engine::render(&project, written, format, &cancel, move |value| {
                        progress.store(value.to_bits(), Ordering::Relaxed);
                    })
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.render_job = None;
                let text = match result {
                    Ok(()) => format!("已导出 {}：{}", format.label(), path.display()),
                    Err(_) if cancelled.load(Ordering::Relaxed) => "已取消导出".to_string(),
                    Err(error) => format!("导出失败：{error:#}"),
                };
                this.export_notice(text);
                cx.notify();
            });
        })
        .detach();
    }

    /// 导出提示：时间线里挂在时间线的提示条上，播放列表里用通用提示。
    fn export_notice(&mut self, text: String) {
        if self.mode == ViewMode::Timeline {
            self.daw_notice = Some((text, Instant::now()));
        } else {
            self.notice = Some((text, Instant::now()));
        }
    }
}

/// 保存框给的路径 → 目标格式。扩展名认不出来就当 WAV，并补上 `.wav`。
fn normalize_target(path: PathBuf) -> (PathBuf, ExportFormat) {
    let known = path
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| {
            ExportFormat::ALL
                .into_iter()
                .find(|format| format.extension().eq_ignore_ascii_case(extension))
        });
    match known {
        Some(format) => (path, format),
        None => {
            let format = ExportFormat::Wav;
            (path.with_extension(format.extension()), format)
        }
    }
}

/// 默认文件名用工程名，替掉 Windows 不认的字符。
fn safe_name(name: &str) -> String {
    let trimmed = name.trim();
    let raw = if trimmed.is_empty() {
        "工程"
    } else {
        trimmed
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

#[cfg(test)]
mod tests {
    use super::*;
    // `super::*` 把 gpui 的 `test` 属性也带了进来，会盖掉 std 的 `#[test]`。
    use core::prelude::v1::test;

    #[test]
    fn target_format_follows_the_extension() {
        for format in ExportFormat::ALL {
            let path = PathBuf::from("mix").with_extension(format.extension());
            assert_eq!(normalize_target(path).1, format);
        }
    }

    #[test]
    fn unknown_extension_falls_back_to_wav() {
        let (path, format) = normalize_target(PathBuf::from("mix.xyz"));
        assert_eq!(format, ExportFormat::Wav);
        assert_eq!(path, PathBuf::from("mix.wav"), "认不出的扩展名要换成 .wav");
    }

    #[test]
    fn missing_extension_gets_one() {
        let (path, format) = normalize_target(PathBuf::from("mix"));
        assert_eq!(format, ExportFormat::Wav);
        assert_eq!(path, PathBuf::from("mix.wav"));
    }
}
