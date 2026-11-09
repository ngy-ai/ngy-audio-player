//! 实时音频处理：均衡、压缩 / 限幅、噪声门、单声道下混、峰值表。
//!
//! 约束和输出层一致：这里跑在音频回调里，不分配、不加锁、不做 IO。
//! 参数从 [`params::FxParams`] 的原子量读，每块同步一次。
//!
//! 唯一的例外是 [`zero_crossings`]：它是时间线吸附用的**离线扫描**纯函数，
//! 只在 UI 后台任务里调用，回调里永远不会碰它。

mod biquad;
mod chain;
mod dynamics;
mod eq;
mod meter;
mod params;
mod zero_crossing;

pub use chain::Chain;
pub use meter::PeakMeter;
pub use params::{
    CompressorSettings, EQ_BANDS, EQ_FREQUENCIES, EQ_RANGE_DB, FxParams, FxSettings, GateSettings,
};
pub use zero_crossing::zero_crossings;

pub(crate) use biquad::Biquad;
