//! 工程的数据模型与存盘。
//!
//! `mod.rs` 只做声明与导出，实现分在 `model`（数据结构）、`persist`（读写）和
//! `relink`（素材丢失后的重新定位）。

mod assets;
mod model;
mod persist;
mod relink;
mod template;

pub use assets::{
    ASSETS_SUFFIX, AssetEntry, CollectCancelled, CollectProgress, CollectReport, assets_dir,
    collect, collect_cancellable, pool, relativized, resolve, unreferenced,
};
pub use model::{
    AutomationLane, AutomationMode, AutomationPoint, Clip, ClipOverlap, CompSegment, Curve,
    EffectKind, EffectParams, EffectSlot, EnvelopePoint, FORMAT_VERSION, FadeCurve, MASTER_OWNER,
    MAX_BUS_DEPTH, MAX_ENVELOPE, MAX_GAIN_DB, MAX_LATENCY_SECS, MAX_MONITOR_DB, MAX_PITCH,
    MAX_PLUGIN_PARAM_NAME, MAX_PLUGIN_PARAMS, MAX_PLUGIN_STATE_BYTES, MAX_RATE,
    MAX_RECORD_LATENCY_MS, MAX_SEND_DB, MIN_GAIN_DB, MIN_PITCH, MIN_RATE, Marker, MasterBus,
    ParamTarget, PluginParam, PluginRef, Project, Send, Track, TrackKind, balance_gains,
    db_to_factor, fader_factor, material_frames, same_param_layout, segment_ranges, send_factor,
    timeline_frames,
};
pub use persist::{load, save};
pub use relink::{
    RelinkChoice, RelinkReport, ambiguous_candidates, apply_relink_choices, missing_sources, relink,
};
pub use template::template_of;
