//! 桌面歌词：把当前这一句词挂到桌面上一块置顶的小窗里。
//!
//! 常见播放器（网易云、QQ 音乐）的桌面歌词就四件事：置顶、可拖、可锁、
//! 跟着播放走。这里都做了，但没多做：
//!
//! - 置顶靠 [`WindowKind::PopUp`]：Windows 上它就是
//!   `WS_EX_TOPMOST | WS_EX_TOOLWINDOW`，不进任务栏、不写任何平台代码；
//! - 拖动交给平台的标题栏热区（`window_control_area(Drag)`），
//!   「锁定」就是不挂那块热区；
//! - 歌词由主视图的 `tick` 每拍推进来，两边只同步文字，不共享播放状态。
//!
//! - `view` 是小窗自己：画当前句与下一句，悬停时露出锁定 / 字号 / 关闭；
//! - `window` 是主视图这一侧的接线：开窗、关窗、把歌词推进去。

mod view;
mod window;

#[cfg(test)]
mod tests;

pub(in crate::ui::player_view) use view::DesktopLyrics;
