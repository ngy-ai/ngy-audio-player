//! 每轨与主总线的电平表组。
//!
//! 混音线程拿的是 `Arc` 句柄：混音器会因为结构变化整份重建，但表句柄由
//! [`MeterBank`] 保管，界面手里的引用不会随重建失效，读数也不会跳成 0。
//!
//! 加锁只发生在「重建混音器」和「界面取数」两条路径上，`mix` 里只碰原子量。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ngy_audio_engine::dsp::PeakMeter;

/// 一条通道的两只表：推子前与推子后。
///
/// 两只都要：只有推子后看不出「是素材过载还是推子推太高」。
#[derive(Debug, Default)]
pub(crate) struct ChannelMeters {
    pub(super) pre: PeakMeter,
    pub(super) post: PeakMeter,
}

impl ChannelMeters {
    /// 整条轨这一块没算（静音 / 独奏未选中）：把表压回 0。
    pub(super) fn clear(&self) {
        self.pre.clear();
        self.post.clear();
    }
}

/// 全部通道的表句柄。
#[derive(Debug, Default)]
pub(crate) struct MeterBank {
    tracks: Mutex<HashMap<u64, Arc<ChannelMeters>>>,
    master: Arc<PeakMeter>,
}

impl MeterBank {
    /// 重建混音器时调用：按工程里的轨道取句柄，顺手丢掉已经不在工程里的轨。
    ///
    /// 不走 `or_default` 之外的捷径：同一 id 必须拿回同一个 `Arc`，否则重建
    /// 之后写进旧句柄的峰值界面就再也读不到了。
    pub(super) fn sync(&self, ids: &[u64]) -> Vec<Arc<ChannelMeters>> {
        let mut tracks = self
            .tracks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        tracks.retain(|id, _| ids.contains(id));
        ids.iter()
            .map(|id| tracks.entry(*id).or_default().clone())
            .collect()
    }

    pub(super) fn master(&self) -> Arc<PeakMeter> {
        self.master.clone()
    }

    /// 界面：读走全部读数。读一次清零一次，混音线程不用等界面。
    pub(crate) fn take(&self) -> MeterFrame {
        let tracks = self
            .tracks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut levels: Vec<TrackLevel> = tracks
            .iter()
            .map(|(id, meters)| TrackLevel {
                track: *id,
                pre: meters.pre.take(),
                post: meters.post.take(),
                pre_clips: meters.pre.take_clips(),
                post_clips: meters.post.take_clips(),
            })
            .collect();
        // 哈希表的顺序每次都可能不同，按 id 排一下：界面对不上号时好查。
        levels.sort_by_key(|level| level.track);
        MeterFrame {
            tracks: levels,
            master: self.master.take(),
            master_clips: self.master.take_clips(),
        }
    }
}

/// 一次读到的全部读数。dB、保持与回落都由界面自己算，内核不管显示。
#[derive(Debug, Clone, Default)]
pub struct MeterFrame {
    pub tracks: Vec<TrackLevel>,
    pub master: f32,
    pub master_clips: u32,
}

/// 一条轨的两只表与各自的削波计数（都是上次读取之后的新增量）。
#[derive(Debug, Clone, Copy, Default)]
pub struct TrackLevel {
    pub track: u64,
    pub pre: f32,
    pub post: f32,
    pub pre_clips: u32,
    pub post_clips: u32,
}
