//! 独占输出后端：把设备从系统混音器手里单独拿过来，少一层系统缓冲。
//!
//! 目前只有 Windows 接了 WASAPI 独占（`docs/adr/0010` 的落地顺序：本仓库主平台先做，
//! macOS 的 hog mode 与 Linux 的 ALSA 直连各自单独验）。别的平台上 [`open`] 直接给
//! 出「还没接」的原因，`super::open_with` 拿到就回退共享模式 —— 界面如实显示，
//! 不假装开了独占。

#[cfg(windows)]
use std::sync::Arc;

#[cfg(windows)]
use crate::state::Shared;

#[cfg(windows)]
use super::OutputProducer;

/// 独占开流之后设备真正用的参数。界面与诊断面板照它显示，不显示「我们想要的」。
#[cfg(windows)]
pub struct ExclusiveConfig {
    pub rate: u32,
    pub channels: u16,
    pub sample_format: String,
    /// 设备缓冲时长（毫秒）。驱动说了算：这台开发机的 USB 声卡固定给 80 ms。
    pub buffer_ms: u32,
    /// 是事件驱动还是轮询。有些驱动只认轮询。
    pub event_driven: bool,
}

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::ExclusiveStream;

/// 打不开独占时的原因（中文，给界面提示与诊断面板用）。
#[cfg(windows)]
pub(super) fn open(
    shared: &Arc<Shared>,
) -> Result<(ExclusiveStream, ExclusiveConfig, OutputProducer), String> {
    windows::open(shared)
}

/// 这个平台没有独占后端时的固定说法。
#[cfg(not(windows))]
pub(super) const UNSUPPORTED: &str = "这个平台还没有接独占后端（目前只有 Windows 是 WASAPI 独占）";
