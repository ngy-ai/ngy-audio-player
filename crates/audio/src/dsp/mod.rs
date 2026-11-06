//! 实时音频处理：均衡、压缩 / 限幅、噪声门、单声道下混、峰值表。
//!
//! 约束和输出层一致：这里跑在音频回调里，不分配、不加锁、不做 IO。
//! 参数从 [`params::FxParams`] 的原子量读，每块同步一次。

mod biquad;
mod chain;
mod dynamics;
mod eq;
mod meter;
mod params;

pub use chain::Chain;
pub use meter::PeakMeter;
pub use params::{
    CompressorSettings, EQ_BANDS, EQ_FREQUENCIES, EQ_RANGE_DB, FxParams, FxSettings, GateSettings,
};

pub(crate) use biquad::Biquad;
