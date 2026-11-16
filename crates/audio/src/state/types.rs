//! 共享面上流动的几种值：播放状态、队列模式、重复方式，以及给界面看的快照。
//!
//! 都是拷贝即走的小结构，和存放它们的 `Shared` 分开：界面读快照时不需要认识
//! 那些原子量。

use crate::decode::Backend;
use crate::loudness::Reading;
use crate::meta::TrackMeta;

/// 队列播到末尾之后怎么办。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    /// 播完最后一首就停。
    #[default]
    Off,
    /// 回到队列开头继续。
    All,
    /// 同一首反复播。
    One,
}

impl Repeat {
    pub(super) fn code(self) -> u8 {
        match self {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        }
    }

    pub(super) fn from_code(code: u8) -> Self {
        match code {
            1 => Repeat::All,
            2 => Repeat::One,
            _ => Repeat::Off,
        }
    }
}

/// 队列的播放方式。随机是一个开关而不是第四种循环：随机 × 循环才有完整语义。
///
/// 界面上把它们合成了一个四态按钮（随机 / 列表循环 / 单曲循环 / 顺序播放），
/// 但引擎这一层保持两维 —— 以后要做「随机 + 单曲循环」也不用改引擎。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueMode {
    pub repeat: Repeat,
    pub shuffle: bool,
}

/// UI 侧看到的状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    /// 没有加载任何曲子。
    Idle,
    /// 正在打开解码器 / 读文件头。
    Loading,
    Playing,
    Paused,
    /// 播到了末尾（或解码流结束）。
    Ended,
    Failed,
}

impl PlaybackState {
    pub fn is_active(self) -> bool {
        matches!(self, PlaybackState::Playing | PlaybackState::Paused)
    }
}

/// 一次快照：UI 每帧读这个，不直接碰引擎内部。
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub state: PlaybackState,
    /// 已播放秒数。
    pub position: f64,
    /// 总时长；未知时为 0。
    pub duration: f64,
    /// 0..1。
    pub volume: f32,
    pub backend: Option<Backend>,
    pub error: Option<String>,
    pub track: Option<std::sync::Arc<TrackMeta>>,
    /// 整条队列播完的序号。队列里还有下一首时引擎会自己接上，不会加这个数。
    pub finished_serial: u64,
    pub device: String,
    /// 当前曲目在队列里的下标（队列的原始顺序，不是播放顺序）。
    pub queue_index: Option<usize>,
    pub mode: QueueMode,
    /// 响度表读数。没在播时各字段是 -inf。
    pub loudness: Reading,
}
