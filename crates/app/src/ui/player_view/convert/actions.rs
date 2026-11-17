//! 两个动作：选输出目录、开跑。
//!
//! 开跑之后界面只负责轮询，任务本身在后台线程里逐个转；关掉对话框不会打断它，
//! 任务被交回主视图，跑完由 `tick` 报一声。

use std::sync::Arc;

use gpui_kit::*;

use ngy_audio_engine::convert;

use super::job::{Job, POLL};
use super::panel::Converter;

impl Converter {
    /// 选输出目录：rfd 是阻塞的，必须去后台开。
    pub(super) fn pick_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picking {
            return;
        }
        self.picking = true;
        let dialog = rfd::FileDialog::new()
            .set_title("选择输出文件夹")
            .set_parent(window);
        let task = cx
            .background_executor()
            .spawn(async move { dialog.pick_folder() });
        cx.spawn_in(window, async move |this, cx| {
            let picked = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.picking = false;
                if let Some(dir) = picked {
                    this.dir = dir;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let sources = self.sources();
        if sources.is_empty() {
            return;
        }

        let dir = self.dir.clone();
        let target = self.format;
        let job = Arc::new(Job::new(sources.len()));
        self.job = Some(job.clone());
        // 交一份给主视图：对话框关掉之后，转换完成仍能在主窗口报一声。
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |view, _| view.convert_job = Some(job.clone()));
        }

        let worker = job.clone();
        cx.background_executor()
            .spawn(async move {
                for (index, source) in sources.iter().enumerate() {
                    if worker.cancelled() {
                        worker.update(|state| state.cancelled = true);
                        break;
                    }
                    worker.update(|state| {
                        state.index = index;
                        state.current = source.display_name();
                        state.fraction = None;
                    });

                    let output = convert::output_path(&dir, source, target);
                    let result = convert::convert(
                        source,
                        target,
                        &output,
                        &worker.cancel,
                        &mut |fraction| {
                            worker.update(|state| state.fraction = fraction);
                        },
                    );

                    match result {
                        Ok(()) => worker.update(|state| state.done += 1),
                        Err(error) => {
                            if worker.cancelled() {
                                worker.update(|state| state.cancelled = true);
                                break;
                            }
                            worker.update(|state| {
                                state
                                    .failures
                                    .push(format!("{}：{error:#}", source.display_name()))
                            });
                        }
                    }
                }
                worker.update(|state| state.finished = true);
            })
            .detach();

        // 轮询到结束为止：面板自己重画，主窗口在 `tick` 里补一条完成提示。
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let finished = this.update(cx, |this, cx| {
                    cx.notify();
                    this.job.as_ref().is_none_or(|job| job.snapshot().finished)
                });
                if !matches!(finished, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }
}
