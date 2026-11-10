//! 多轨工程内核。
//!
//! 和 `ngy-audio-engine`（播放器内核）是平行的两套东西：
//!
//! * `ngy-audio-engine` 面对「一条队列、一首一首播」，状态是单曲目的；
//! * 这个 crate 面对「一张时间线、多条轨同时出声」，状态是工程级的。
//!
//! 两者共用下层：解码、重采样、cpal 输出都从 `ngy-audio-engine` 拿，不重复实现。
//!
//! 分层：
//!
//! * [`time`] —— 工程内部唯一的时间单位是采样帧，秒只在界面边界出现；
//! * [`project`] —— 工程 / 轨道 / 片段的纯数据模型与 JSON 读写；
//! * [`automation`] —— 参数曲线求值，实时回放与离线渲染共用；
//! * [`edit`] —— 片段的样本级非破坏性编辑，纯映射函数；
//! * [`snap`] —— 拖动时的吸附计算，纯函数；
//! * [`snap_crossings`] —— 零交叉吸附的离线扫描（解码只在这里，供 UI 后台调用）；
//! * [`plugin`] —— CLAP 插件的扫描与描述缓存（ADR 0009，实例不在这一层）；
//! * [`engine`] —— 把工程喂给输出设备的混音与传输控制。

pub mod automation;
pub mod edit;
pub mod engine;
pub mod plugin;
pub mod project;
pub mod snap;
pub mod snap_crossings;
pub mod time;

pub use project::{Clip, Project, Track};
pub use time::Frames;
