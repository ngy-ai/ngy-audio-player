//! 主视图：歌单、播放列表、正在播放、传输控制。
//!
//! 拆成「状态 → 动作 → 渲染」三层：
//!
//! - `view` 持有 [`PlayerView`] 的字段与定时刷新；
//! - `queue` / `playqueue` / `playback` / `import` / `external` / `tracks` /
//!   `batch` / `playlists` / `dialogs` / `library` / `file_picker` /
//!   `file_assoc` / `lyrics` / `menu` / `automation_write` 各自管一类动作；
//!   `automation` 管曲线子轨道的绘制与编辑；
//!   `timeline_markers` 管标记带的绘制、命中与增删改；
//! - `render` 只负责把状态画出来，不修改状态；
//! - `seek` / `settings` 是没有视图依赖的纯工具。

mod ab_loop;
mod asset_pool;
mod automation;
mod automation_write;
mod batch;
mod collect;
mod convert;
mod desktop_lyrics;
mod device_recovery;
mod diagnostics;
mod dialogs;
mod editor;
mod effects;
mod external;
mod file_assoc;
mod file_picker;
mod import;
mod keymap;
mod library;
mod lyrics;
mod menu;
mod mixer;
mod playback;
mod playlists;
mod playqueue;
mod plugin_scan;
mod project_files;
mod project_history;
mod project_recovery;
mod queue;
mod record;
mod record_recovery;
mod relink;
mod render;
mod seek;
mod settings;
mod snapshots;
mod spectral;
mod templates;
mod tick;
mod timeline;
mod timeline_clip_ops;
mod timeline_edit;
mod timeline_edits;
mod timeline_envelope;
mod timeline_export;
mod timeline_fade;
mod timeline_loop;
mod timeline_markers;
mod timeline_rate;
mod timeline_snap;
mod tracks;
mod view;

#[cfg(test)]
mod tests;

pub use view::PlayerView;
