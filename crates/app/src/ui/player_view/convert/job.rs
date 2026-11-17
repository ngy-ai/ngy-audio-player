//! 一次转换的共享状态：后台线程写、界面读，取消靠原子量。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// 界面刷新间隔：转换进度没必要每帧重画。
pub(super) const POLL: Duration = Duration::from_millis(120);

/// 一次转换的共享状态。后台线程写，界面读。
#[derive(Clone, Default)]
pub(super) struct RunState {
    pub(super) total: usize,
    /// 正在转第几个（从 0 开始）。
    pub(super) index: usize,
    pub(super) current: String,
    /// 当前文件的进度；`None` 表示总长未知。
    pub(super) fraction: Option<f32>,
    /// 已经成功的文件数。
    pub(super) done: usize,
    pub(super) failures: Vec<String>,
    pub(super) finished: bool,
    pub(super) cancelled: bool,
}

impl RunState {
    /// 完成后的总结，主窗口与面板共用同一句。
    pub(super) fn summary(&self) -> String {
        if self.cancelled {
            return format!(
                "转换已取消：完成 {} 个，失败 {} 个",
                self.done,
                self.failures.len()
            );
        }
        if self.failures.is_empty() {
            format!("转换完成：{} 个文件", self.done)
        } else {
            format!(
                "转换完成：{} 个成功，{} 个失败",
                self.done,
                self.failures.len()
            )
        }
    }
}

/// 正在跑（或刚跑完）的一次转换。
pub(in crate::ui::player_view) struct Job {
    state: Mutex<RunState>,
    pub(super) cancel: AtomicBool,
}

impl Job {
    pub(super) fn new(total: usize) -> Self {
        Self {
            state: Mutex::new(RunState {
                total,
                ..Default::default()
            }),
            cancel: AtomicBool::new(false),
        }
    }

    pub(super) fn snapshot(&self) -> RunState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(super) fn update(&self, edit: impl FnOnce(&mut RunState)) {
        if let Ok(mut state) = self.state.lock() {
            edit(&mut state);
        }
    }
}
