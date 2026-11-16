//! 按块混音：每轨一个流，每流按时间线命中片段才产出样本。
//!
//! 这一层不碰线程和设备，输入是「当前块从哪里开始」，输出是一块填好的
//! 2 声道交错样本。单独拆出来是为了能脱离音频设备做单元测试。
//!
//! 分工：`mixdown` 是块级总控（游标、重建判定、参数与自动化），`routing` 算
//! 求值顺序并把信号按连接送到下游，`track` 是一条轨的若干片段流，`clip` 把
//! 单个片段解码成样本，`readback` 把自动化这一块真正生效的值交回界面。
//! 对外只暴露 [`Mixer`]。

mod clip;
mod effect;
mod fit;
mod master;
mod meter;
mod mixdown;
mod pdc;
mod readback;
mod routing;
mod track;
mod ui_sync;

#[cfg(test)]
mod tests;

pub(super) use meter::MeterBank;
pub use meter::{MeterFrame, TrackLevel};
pub(crate) use mixdown::Mixer;
pub(crate) use readback::AutoReadback;
