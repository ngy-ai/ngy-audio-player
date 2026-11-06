//! 工程导出：把整条时间线离线混成音频文件。
//!
//! 离线渲染不经过输出设备，比实时快得多；混音器与实时播放共用同一套，
//! 所以导出的就是播放时听到的。渲染本身在 `ngy_daw::engine`，
//! 边算边写盘、中途失败会删掉半截文件。
//!
//! 分工：`job` 是后台任务的进度与取消句柄，`render` 负责弹框与启动渲染，
//! `range` 是标尺上的导出区间，`settings` 存导出选项，`paths` 管文件名与格式。

mod job;
mod paths;
mod range;
mod render;
mod segments;
mod settings;

pub(super) use job::RenderJob;
pub(super) use settings::{
    bitrate_menu_label, bitrate_setting, depth_menu_label, depth_setting, dither_menu_label,
    dither_setting, next_bitrate, next_depth, next_dither, next_normalize, next_preset,
    normalize_menu_label, normalize_setting, preset_menu_label, preset_setting, saved_bitrate,
    saved_depth, saved_dither, saved_normalize, saved_preset, saved_segment_head, saved_stem_bus,
    saved_stems, segment_head_menu_label, segment_head_setting, stem_bus_menu_label,
    stem_bus_setting, stems_menu_label, stems_setting,
};

#[cfg(test)]
mod tests;
