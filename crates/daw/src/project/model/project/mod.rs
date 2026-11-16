//! 工程的聚合根：持有轨道、标记、自动化，负责增删改与查找。
//!
//! 跨对象校验在 [`validate`] 子模块里，只在加载时跑（`persist::load`），
//! 不做静默修补：工程有问题就该明确告诉用户，否则下次保存会把错误固化进文件。
//! 运行时的防御性断言由混音器自己负责。
//!
//! 增删改按对象分了子模块：片段与 take 组在 `clips`、轨道与路由在 `tracks`、
//! 插入链与发送在 `effects`、标记在 `markers`、发号器与 id 清单在 `ids`。
//! 这里只留结构体本身、常量与发号器——聚合根的基本面，别处都要用。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::automation::{AutomationLane, ParamTarget};
use super::marker::Marker;
use super::master::MasterBus;
use super::track::Track;
use crate::time::{Frames, seconds_to_frames};

mod clips;
mod comp;
mod effects;
mod ids;
mod markers;
mod tracks;
mod validate;

pub use comp::CompSegment;

/// 工程文件格式版本。
///
/// 只增字段不改语义时不用动这个数（`serde(default)` 能兼容旧文件）；
/// 删字段、改字段含义时才 +1，加载时拒绝比自己新的文件。
pub const FORMAT_VERSION: u32 = 1;

/// 切分时在切点两侧各留的淡化长度（帧）。
///
/// 硬切是个阶跃，会在频谱上铺开一片「咔嗒」；5 ms 的斜坡听不出来，
/// 又足够把阶跃磨掉。按固定帧数而不是秒，是为了让模型不依赖采样率。
pub(super) const SPLIT_FADE: Frames = 240;

/// 拼版接缝的交叉淡化长度（帧）：10 ms @48 kHz。
///
/// 比 `SPLIT_FADE` 长：切分是同一段素材的两半，淡化只要遮住一次跳变；换 take 是
/// 两段不同的录音，需要更长的等功率过渡才听不出接缝。
pub(super) const COMP_FADE: Frames = 480;

/// 总线嵌套上限。超过这个层数，工程本身就难看清了，链路延迟也越滚越大。
pub const MAX_BUS_DEPTH: usize = 10;

/// 录音延迟校准的上限（毫秒）。
///
/// 半秒已经是「明显不对」的量级：正常声卡是几到几十毫秒。再往上是把设备缓冲
/// 长度填错了，与其接受一个荒唐值把片段整体搬走，不如拒绝并让人回去看设置。
pub const MAX_RECORD_LATENCY_MS: f32 = 500.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// 工程采样率。一旦建好就不再变：改它意味着所有素材要重采样一遍。
    pub sample_rate: u32,
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// 主总线。固定存在、不可删除，所以不做成 `Track`。
    #[serde(default)]
    pub master: MasterBus,
    /// 自动化轨（A2 起生效）。与轨道分开存，删除效果槽时好统一清理。
    #[serde(default)]
    pub automation: Vec<AutomationLane>,
    /// 时间线标记（E3 起生效）。
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// take 组的分段选遍：组号 → 按起点排序、互不重叠的覆盖区间。
    ///
    /// 没覆盖到的地方退回当前 take；只在存盘 / 加载时校验，运行期不静默修补。
    /// 用 `BTreeMap` 而不是 `HashMap`：工程文件要能稳定 diff、存→读→存字节一致。
    #[serde(default)]
    comps: BTreeMap<u64, Vec<CompSegment>>,
    /// 录音延迟校准（毫秒）：录进来的素材比播放头晚这么多。
    ///
    /// 这是「设备输入延迟 + 缓冲」的合成值，宿主测不出来（cpal 不报采集缓冲），
    /// 所以只能由用户用回路校一次，之后每次录音都按它把片段起点前移。
    #[serde(default)]
    pub record_latency_ms: f32,
    /// 统一发号，避免轨道和片段各自维护计数器后在存盘/读盘之间撞号。
    #[serde(default)]
    pub(crate) next_id: u64,
}

impl Project {
    pub fn new(name: impl Into<String>, sample_rate: u32) -> Self {
        Self {
            version: FORMAT_VERSION,
            name: name.into(),
            sample_rate: sample_rate.max(1),
            tracks: Vec::new(),
            master: MasterBus::default(),
            automation: Vec::new(),
            markers: Vec::new(),
            comps: BTreeMap::new(),
            record_latency_ms: 0.0,
            next_id: 1,
        }
    }

    /// 校准值换算成工程帧。负数、NaN 一律当 0：素材不会比播放头还早到。
    pub fn record_offset_frames(&self) -> Frames {
        let ms = self.record_latency_ms;
        if !ms.is_finite() || ms <= 0.0 {
            return 0;
        }
        seconds_to_frames(f64::from(ms) / 1000.0, self.sample_rate)
    }

    /// 录音片段该落到哪一帧：按校准值把起点前移，但不会越过工程开头。
    pub fn record_start(&self, start: Frames) -> Frames {
        start.saturating_sub(self.record_offset_frames())
    }

    /// 新工程的默认采样率。和播放内核的默认设备率一致，减少一次重采样。
    pub fn default_rate() -> u32 {
        48_000
    }

    /// 为一个参数建一条自动化轨。
    pub fn add_automation(&mut self, target: ParamTarget) -> u64 {
        let id = self.take_id();
        self.automation.push(AutomationLane::new(id, target));
        id
    }

    /// 工程总长：最后一个可播片段的结束位置。没有片段时为 0。
    ///
    /// 只看可播片段：被搁下的 take 再长也不该把工程（以及导出范围）撑长。
    pub fn length(&self) -> Frames {
        self.tracks.iter().map(Track::end).max().unwrap_or(0)
    }

    pub(super) fn take_id(&mut self) -> u64 {
        // 0 是保留值：界面上常拿 0 当「没有选中」。
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }
}
