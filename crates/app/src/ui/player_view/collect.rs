//! 收集素材：把工程引用到的文件复制进 `<工程名>.assets/`，让工程目录自包含。
//!
//! 复制在后台线程跑：大工程不会卡住界面，工具条上有进度条和「取消」。取消或
//! 复制失败时内核会删掉**本轮**新建的副本，工程仍保持原来的绝对路径、原来还能播。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gpui_kit::*;

use ngy_daw::project::{self, CollectCancelled};

use super::view::PlayerView;

/// 一次正在跑的收集：进度与取消都走原子量，界面每拍读一次。
#[derive(Clone)]
pub(super) struct CollectJob {
    /// 0..1 的进度，`f32` 借用 `to_bits` 塞进 `AtomicU32`。
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
}

impl CollectJob {
    pub(super) fn percent(&self) -> f32 {
        f32::from_bits(self.progress.load(Ordering::Relaxed))
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl PlayerView {
    pub(super) fn collect_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project_path) = self.project_path.clone() else {
            self.edit_notice("先把工程保存到磁盘，再收集素材", cx);
            return;
        };
        if self.collect_job.is_some() {
            self.edit_notice("已经在收集素材了，等它跑完或点「取消」", cx);
            return;
        }
        let project_dir = project_path.parent().map(|dir| dir.to_path_buf());
        let mut candidate = self.project.clone();

        let job = CollectJob {
            progress: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let progress = job.progress.clone();
        let cancel = job.cancel.clone();
        self.collect_job = Some(job);
        self.edit_notice("正在收集素材…", cx);

        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    project::collect_cancellable(
                        &mut candidate,
                        &project_path,
                        cancel.as_ref(),
                        // 内核报的是字节级进度：一份几百 MB 的采样也能看到数字在动。
                        |done| {
                            let value = done.ratio().clamp(0.0, 1.0);
                            progress.store(value.to_bits(), Ordering::Relaxed);
                        },
                    )
                    .map(|report| (candidate, report))
                })
                .await;

            let _ = this.update_in(cx, move |this, window, cx| {
                this.collect_job = None;
                match result {
                    Ok((mut candidate, report)) => {
                        // `collect` 写下的是相对路径（存盘用的形式）；内存里始终要
                        // 绝对路径，否则解码就得看当前工作目录。
                        if let Some(dir) = project_dir.as_deref() {
                            project::resolve(&mut candidate, dir);
                        }
                        if report.copied > 0 {
                            this.push_undo();
                            this.project = candidate;
                            this.sync_project();
                            this.sync_track_sliders(window, cx);
                        }
                        this.edit_notice(collect_summary(&report), cx);
                    }
                    Err(error) if error.downcast_ref::<CollectCancelled>().is_some() => {
                        this.edit_notice("已取消收集素材，本轮复制的文件已清理", cx);
                    }
                    Err(error) => {
                        this.edit_notice(format!("收集素材失败：{error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// 工具条上的取消按钮：只置标志，真正的回滚在内核下一次检查时做。
    pub(super) fn cancel_collect(&mut self, cx: &mut Context<Self>) {
        let Some(job) = &self.collect_job else {
            return;
        };
        job.cancel();
        self.edit_notice("正在取消收集素材…", cx);
    }
}

/// 把统计拼成一句人话，三种结果分开说，别让用户猜「没复制」是哪种没复制。
fn collect_summary(report: &project::CollectReport) -> String {
    let folder = report
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| report.dir.display().to_string());
    let mut text = if report.copied > 0 {
        format!("已收集 {} 个素材到「{folder}」", report.copied)
    } else if report.reused > 0 {
        format!("素材已经都在「{folder}」里了")
    } else {
        "没有可收集的素材".to_string()
    };
    if report.copied > 0 && report.reused > 0 {
        text.push_str(&format!("（{} 个本来就在）", report.reused));
    }
    if !report.missing.is_empty() {
        text.push_str(&format!(
            "；{} 个素材找不到，先用「重新定位素材…」指回去",
            report.missing.len()
        ));
    }
    if report.copied > 0 {
        text.push_str("（记得保存工程）");
    }
    text
}
