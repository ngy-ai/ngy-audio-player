//! 导出对话框与后台渲染：选目标文件、起线程、把结果写回提示条。
//!
//! 渲染在后台线程跑，界面这一侧只拿两个原子量（进度、取消），
//! 渲染结束后再回主线程更新状态与提示。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::export::ExportFormat;
use ngy_daw::engine::{Normalize, RenderOptions, StemOptions};
use ngy_daw::time::frames_to_seconds;

use crate::shell;

use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::job::RenderJob;
use super::paths::{normalize_target, safe_name};

impl PlayerView {
    /// 「导出工程…」：先弹保存框，再在后台离线渲染。
    pub(in crate::ui::player_view) fn render_project_dialog(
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
        if self.project.length() == 0 {
            self.export_notice("工程里还没有片段，没有可导出的内容".into());
            cx.notify();
            return;
        }

        self.dialog_open = Some("导出工程");
        let suggested = match self.export_range {
            Some((start, end)) => {
                let rate = self.project.sample_rate;
                format!(
                    "{} {:.2}-{:.2}s.wav",
                    safe_name(&self.project.name),
                    frames_to_seconds(start, rate),
                    frames_to_seconds(end, rate)
                )
            }
            None => format!("{}.wav", safe_name(&self.project.name)),
        };
        let directory = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new().set_title("导出工程");
                    // 只列这台机器真能编码的格式：选一个缺编码器的格式再失败一次没意义。
                    // 探测结果有进程内缓存，不会每次点导出都起进程。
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
                    this.start_render(path, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 取消正在跑的导出。渲染会在下一块停下并删掉半截文件。
    pub(in crate::ui::player_view) fn cancel_render(&mut self, cx: &mut Context<Self>) {
        let Some(job) = &self.render_job else {
            return;
        };
        job.cancel();
        self.export_notice("正在取消导出…".into());
        cx.notify();
    }

    fn start_render(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // 保存框里可能没写扩展名，也可能写了个不认识的：一律按 WAV 收尾。
        let (picked, picked_format) = normalize_target(path);
        let stems = self.export_stems;
        let include_bus = self.stem_include_bus;
        let manual = RenderOptions {
            format: picked_format,
            normalize: self.export_normalize,
            depth: self.export_depth,
            dither: self.export_dither,
            bitrate_kbps: self.export_bitrate,
            output_rate: None,
            true_peak_ceiling_db: None,
            stems: stems.then_some(StemOptions { include_bus }),
        };
        // 预设只在导出这一刻覆盖选项，工程的任何字段都不动。
        let options = self.render_preset.apply(manual);
        if !options.format.available() {
            self.export_notice(format!(
                "导出 {} 需要 ffmpeg 带 {} 编码器；没装时只能导出 WAV",
                options.format.label(),
                options.format.encoder().unwrap_or("对应")
            ));
            return;
        }
        // 预设可能换了格式，扩展名要跟着改，免得 `.wav` 里装的是 AAC。
        let path = picked.with_extension(options.format.extension());

        let project = self.project.clone();
        // 分轨是一条音频轨一个文件，提示里要说清会出几个。
        let stem_count = project
            .tracks
            .iter()
            .filter(|track| !track.is_bus() && !track.clips.is_empty())
            .count();
        // 选区在渲染开始时定下来：中途改选区只影响下一次导出。
        let range = self.export_range;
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
                    // 两条路都返回实际写出的第一个文件，好让「定位 / 试听」有东西可用。
                    if stems {
                        ngy_daw::engine::render_stems(
                            &project,
                            range,
                            written,
                            options,
                            &cancel,
                            move |value| {
                                progress.store(value.to_bits(), Ordering::Relaxed);
                            },
                        )
                        .map(|files| files.into_iter().next())
                    } else {
                        ngy_daw::engine::render(
                            &project,
                            range,
                            written.clone(),
                            options,
                            &cancel,
                            move |value| {
                                progress.store(value.to_bits(), Ordering::Relaxed);
                            },
                        )
                        .map(|()| Some(written))
                    }
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.render_job = None;
                let text = match result {
                    Ok(first) => {
                        // 记住成品位置，「定位上次导出的文件」要靠它。
                        this.last_export = first;
                        if stems {
                            let directory = path
                                .parent()
                                .map(Path::to_path_buf)
                                .unwrap_or_else(|| path.clone());
                            format!(
                                "已导出 {stem_count} 个分轨（{}）到 {}",
                                if include_bus {
                                    "含总线与主链"
                                } else {
                                    "推子后、不含总线"
                                },
                                directory.display()
                            )
                        } else {
                            format!(
                                "已导出 {}{}：{}",
                                options.format.label(),
                                if options.normalize == Normalize::Off {
                                    ""
                                } else {
                                    "（归一化）"
                                },
                                path.display()
                            )
                        }
                    }
                    Err(_) if cancelled.load(Ordering::Relaxed) => "已取消导出".to_string(),
                    Err(error) => format!("导出失败：{error:#}"),
                };
                this.export_notice(text);
                cx.notify();
            });
        })
        .detach();
    }

    /// 把上次导出的成品加进播放列表并直接播放，回头听一遍。
    pub(in crate::ui::player_view) fn audition_last_export(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.last_export.clone() else {
            self.export_notice("还没有导出过文件".into());
            cx.notify();
            return;
        };
        if !path.is_file() {
            self.last_export = None;
            self.export_notice(format!("文件已经不在了：{}", path.display()));
            cx.notify();
            return;
        }
        // 切回播放列表：时间线里看不到列表，也不好比较成品和工程的差别。
        if self.mode == ViewMode::Timeline {
            self.set_view_mode(ViewMode::Player, window, cx);
        }
        self.add_paths(vec![path], true, window, cx);
    }

    /// 在文件管理器里定位上次导出的成品。文件被挪走就顺手忘掉它。
    pub(in crate::ui::player_view) fn reveal_last_export(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.last_export.clone() else {
            self.export_notice("还没有导出过文件".into());
            cx.notify();
            return;
        };
        if !path.is_file() {
            self.last_export = None;
            self.export_notice(format!("文件已经不在了：{}", path.display()));
            cx.notify();
            return;
        }
        if let Err(error) = shell::reveal(&path) {
            self.export_notice(format!("打开文件管理器失败：{error:#}"));
            cx.notify();
        }
    }

    /// 导出提示：时间线里挂在时间线的提示条上，播放列表里用通用提示。
    pub(in crate::ui::player_view) fn export_notice(&mut self, text: String) {
        if self.mode == ViewMode::Timeline {
            self.daw_notice = Some((text, Instant::now()));
        } else {
            self.notice = Some((text, Instant::now()));
        }
    }
}
