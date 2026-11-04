//! 一次正在跑的导出：进度与取消。
//!
//! 两个量都走原子量，界面每帧读一次，不为一个百分比加锁。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// 一次正在跑的导出。
pub(in crate::ui::player_view) struct RenderJob {
    /// 0..1 的进度，`f32` 借用 `to_bits` 塞进 `AtomicU32`。
    pub(super) progress: Arc<AtomicU32>,
    pub(super) cancel: Arc<AtomicBool>,
}

impl RenderJob {
    pub(in crate::ui::player_view) fn percent(&self) -> f32 {
        f32::from_bits(self.progress.load(Ordering::Relaxed))
    }

    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
