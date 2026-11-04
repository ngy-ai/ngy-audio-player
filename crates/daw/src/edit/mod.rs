//! 片段的样本级非破坏性编辑。
//!
//! 操作只存进工程（`Clip.edits`），素材文件自始至终不动；播放、离线渲染、
//! 分轨导出都走同一份 [`apply::apply`]。三组路径本来就共用 `Mixer::mix`，
//! 这里只负责把「操作列表 → 片段内第 n 帧取哪个源头帧」算成一张映射表。
//!
//! 分工：`operation` 只定义数据，`apply` 只算纯函数与采样，`tests` 放单测。
//! 这个模块不依赖 GPUI，也不认识 `Mixer`。

mod apply;
mod operation;

#[cfg(test)]
mod tests;

pub use apply::{
    MAX_EDIT_SECONDS, apply, insertion_point, logical_length, max_source_frames,
    selection_to_source, validate,
};
pub use operation::{EditOperation, MAX_EDIT_GAIN_DB, MAX_NORMALIZE_DB, MIN_EDIT_GAIN_DB};
