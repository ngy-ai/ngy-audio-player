//! 声波 —— 跨平台音频播放器的界面层。
//!
//! 音频本身完全在 `ngy-audio-engine` 里，这里只负责「把状态画出来、把点击传下去」。

pub mod app;
pub mod instance;
pub mod shell;
pub mod ui;
