//! 工程的数据模型与存盘。
//!
//! `mod.rs` 只做声明与导出，实现分在 `model`（数据结构）和 `persist`（读写）。

mod model;
mod persist;

pub use model::{Clip, ClipOverlap, FORMAT_VERSION, MAX_GAIN_DB, MIN_GAIN_DB, Project, Track};
pub use persist::{load, save};
