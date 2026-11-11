//! CLAP 插件宿主的第一步：扫描、描述与结果缓存（ADR 0009）。
//!
//! 放在 `daw` 而不是 `audio`，是因为 `AGENTS.md` 明确「不让插件概念漏进
//! `crates/audio`」：播放内核只认识解码、重采样、输出，多轨工程才需要认识插件。
//! Task.md 的 M1-9 范围里写的是 `crates/audio/src/plugin/`，与这条硬约束冲突，
//! 按文件头约定以 `AGENTS.md` 为准。
//!
//! 这里**不创建插件实例、不处理音频**：实例只活在混音线程（`engine/mixer/`），
//! 扫描得到的是纯数据，界面可以放心在后台线程里拿着走。
//! `mod.rs` 只做声明与导出，实现按职责分在 `descriptor` / `scan` / `cache`。

mod cache;
mod catalog;
mod descriptor;
mod dirs;
mod instance;
mod scan;

#[cfg(test)]
pub(crate) mod tests;

pub use cache::PluginCache;
pub use catalog::{ScanReport, scan_all};
pub use descriptor::PluginInfo;
pub use dirs::{CLAP_PATH_ENV, default_plugin_dirs};
pub use instance::PluginRunner;
pub use scan::{MAX_SCAN_DEPTH, MAX_SCAN_ENTRIES, describe, scan_paths};
