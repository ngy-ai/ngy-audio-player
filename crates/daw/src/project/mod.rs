//! 工程的数据模型与存盘。
//!
//! `mod.rs` 只做声明与导出，实现分在 `model`（数据结构）和 `persist`（读写）。

mod model;
mod persist;

pub use model::{
    AutomationLane, AutomationMode, AutomationPoint, Clip, ClipOverlap, Curve, EffectKind,
    EffectParams, EffectSlot, EnvelopePoint, FORMAT_VERSION, FadeCurve, MAX_BUS_DEPTH,
    MAX_ENVELOPE, MAX_GAIN_DB, MAX_SEND_DB, MIN_GAIN_DB, Marker, MasterBus, ParamTarget, Project,
    Send, Track, TrackKind, balance_gains, db_to_factor, fader_factor, segment_ranges, send_factor,
};
pub use persist::{load, save};
