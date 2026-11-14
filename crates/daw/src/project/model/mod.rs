//! 工程 / 轨道 / 片段的纯数据模型。
//!
//! 这里不碰文件、不碰设备、不启动线程：只有数据与纯函数，方便单独测试。
//! 所有时间量都是**工程采样率下的帧**；片段的 `offset` 也是，换算成源文件帧
//! 是播放器的事，不是模型的事。
//!
//! 分工：`project` 是跨对象的聚合与校验，其余每个文件对应一个对象。
//! 需要跨对象语义时（比如路由校验），只在 `project` 里做，别的文件不反向引用。

mod automation;
mod clip;
mod effect;
mod envelope;
mod fade;
mod gain;
mod marker;
mod master;
mod project;
mod track;

#[cfg(test)]
mod tests;

pub use automation::{AutomationLane, AutomationMode, AutomationPoint, Curve, ParamTarget};
pub use clip::{Clip, MAX_PITCH, MAX_RATE, MIN_PITCH, MIN_RATE, material_frames, timeline_frames};
pub use effect::{
    EffectKind, EffectParams, EffectSlot, MAX_LATENCY_SECS, MAX_PLUGIN_PARAM_NAME,
    MAX_PLUGIN_PARAMS, MAX_PLUGIN_STATE_BYTES, PluginParam, PluginRef, Send, same_param_layout,
};
pub use envelope::{EnvelopePoint, MAX_ENVELOPE};
pub use fade::FadeCurve;
pub use gain::{
    MAX_GAIN_DB, MAX_SEND_DB, MIN_GAIN_DB, balance_gains, db_to_factor, fader_factor, send_factor,
};
pub use marker::{Marker, segment_ranges};
pub use master::{MASTER_OWNER, MasterBus};
pub use project::{CompSegment, FORMAT_VERSION, MAX_BUS_DEPTH, MAX_RECORD_LATENCY_MS, Project};
pub use track::{ClipOverlap, MAX_MONITOR_DB, Track, TrackKind};
