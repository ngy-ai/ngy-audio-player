//! 多轨时间线视图：工程工具条、刻度、轨道行、片段与播放头。
//!
//! 这一层只做两件事：把工程画成时间线，把界面操作翻译成混音引擎的命令。
//! 混音、解码、输出都在 `ngy-daw` 里，这里不碰。

mod canvas;
mod clip_preview;
mod clip_row;
mod fade;
mod head;
mod layout;
mod metrics;
mod take;
mod toolbar;
mod types;

pub(super) use fade::fade_frames_from;
pub(super) use metrics::{DEFAULT_ZOOM, MARKER_HEIGHT, frames_at_pixels};
pub(super) use types::{FadeEdge, ViewMode};

#[cfg(test)]
mod tests;
