//! 视图的状态与生命周期：构造一次，之后靠 [`PlayerView::tick`] 跟着引擎走。
//!
//! 拆成三块：`state`（字段清单与两个派生量之外的类型、拍间隔常量）、
//! `init`（构造：开设备、读设置、恢复副本、拉起常驻 tick）、`query`（沿用同一份
//! 列表时用到的几个小查询）。字段说明都留在 `state` 里，改结构只看那一个文件。

mod init;
mod query;
mod state;

pub use state::PlayerView;
pub(in crate::ui::player_view) use state::{METER_TICK, PreviewState, TICK};
