//! 桌面歌词：把当前这一句词挂到桌面上一块置顶的小窗里。
//!
//! 常见播放器（网易云、QQ 音乐）的桌面歌词就四件事：置顶、可拖、可锁、
//! 跟着播放走。这里都做了，但没多做：
//!
//! - 置顶靠 [`WindowKind::PopUp`]：Windows 上它就是
//!   `WS_EX_TOPMOST | WS_EX_TOOLWINDOW`，不进任务栏、不写任何平台代码；
//! - 拖动交给平台的标题栏热区（`window_control_area(Drag)`），
//!   「锁定」就是不挂那块热区；
//! - 平时完全透明，只有鼠标指到窗口上才铺半透明暗底、露出工具条和右下角的
//!   缩放手柄 —— 歌词贴着桌面时不挡壁纸；
//! - 工具条贴在窗口底边（绝对定位），改字号、换行都不会把按钮顶得上下跳；
//! - PopUp 窗口不认 `is_resizable`（Windows 上不带 `WS_THICKFRAME`），
//!   所以宽高由右下角手柄自己拖，尺寸存进设置，下次开窗沿用；
//! - 歌词由主视图的 `tick` 每拍推进来，两边只同步文字，不共享播放状态。
//!
//! 各模块分工：
//!
//! - `view` 是小窗自己：画当前句与下一句，悬停时露出锁定 / 字号 / 关闭 / 设置；
//! - `config` 是外观配置（总在最前、对齐、配色）与那块设置面板；
//! - `topmost` 是「总在最前」的运行时开关（gpui 只在建窗时决定置顶）；
//! - `window` 是主视图这一侧的接线：开窗、关窗、把歌词推进去。

mod config;
mod topmost;
mod view;
mod window;

#[cfg(test)]
mod tests;

pub(in crate::ui::player_view) use view::DesktopLyrics;
