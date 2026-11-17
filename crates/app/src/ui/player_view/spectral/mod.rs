//! 频谱修复：频谱图、笔刷蒙版与频域重建。
//!
//! 与「正在播放」那排装饰性的频谱柱无关 —— 这一块是编辑器：一条曲目摊成
//! 帧 × 频率的二维图，涂哪块就修哪块。
//!
//! 拆成八块：
//!
//! * [`panel`]：状态、生命周期、时间窗与坐标换算；
//! * [`types`]：工具、一步操作、笔刷设置、画布坐标这些共用小类型；
//! * [`notice`] / [`slider`]：提示文本与滑块取值这两份小工具；
//! * [`session`]：和视图之间的接线（开关面板、按曲缓存编辑、定时轮询）；
//! * [`raster`]：把频谱和蒙版画成一张位图（GPUI 只吃整张图，这里自己上色）；
//! * [`input`]：鼠标 → 帧 / bin 的笔刷；
//! * [`actions`]：分析、重建、试听、导出；
//! * [`render`]：布局与控件（工具条 / 画布 / 参数栏 / 状态行各一个子模块）。

mod actions;
mod input;
mod notice;
mod panel;
mod raster;
mod render;
mod session;
mod slider;
mod types;

#[cfg(test)]
mod tests;

pub(super) use notice::{fresh_notice, notice_text};
pub(super) use panel::SpectralPanel;
pub(super) use slider::value_of;
pub(super) use types::{MIN_SPAN, RectDrag, Step, Stroke, Tool, View};
