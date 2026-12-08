//! 视图行为测试：按被测动作分文件，夹具在 `harness`。
//!
//! 依赖 `testdata/` 的用例在样本缺失时跳过，方便没有样本的环境跑其余部分。

mod ab_loop;
mod automation;
mod automation_write;
mod collect;
mod convert;
mod desktop_lyrics;
mod diagnostics;
mod edits;
mod envelope;
mod export;
mod fade;
mod file_assoc;
mod harness;
mod keymap;
mod library;
mod lyrics;
mod markers;
mod menu;
mod mixer;
mod monitor;
mod output_mode;
mod playback;
mod playlists;
mod playqueue;
mod plugin_scan;
mod queue;
mod record;
mod recovery;
mod relink;
mod rows;
mod seek;
mod snap;
mod snapshots;
mod take;
mod templates;
