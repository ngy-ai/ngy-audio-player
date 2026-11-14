//! 一条轨：音频轨持有片段，总线轨只接收其他轨汇过来的信号。

use serde::{Deserialize, Serialize};

use super::clip::Clip;
use super::effect::{EffectSlot, Send};
use super::gain::{balance_gains, fader_factor};
use crate::time::Frames;

/// 轨道的用途。视觉上要能区分，但控件是同一套。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    /// 音频轨：放片段、出声音。
    #[default]
    Audio,
    /// 总线轨（编组 / 辅助）：不持有片段，只把子轨的输入汇总后往下送。
    Bus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub clips: Vec<Clip>,
    /// 轨道增益，dB。
    #[serde(default)]
    pub gain_db: f32,
    /// -1 全左，0 居中，1 全右。音频轨按「平衡」处理：居中时不加不减。
    #[serde(default)]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    /// 音频轨还是总线轨。默认音频轨，旧工程读进来不会多出总线。
    #[serde(default)]
    pub kind: TrackKind,
    /// 输出去向：`None` 是主总线，`Some(id)` 是那条总线轨。
    ///
    /// 不拿 0 当哨兵：id 0 在所有对象里都表示「没有选中」，
    /// 混进路由会让「未选中」和「送主总线」分不清。
    #[serde(default)]
    pub output: Option<u64>,
    /// 插入效果链，槽顺序就是处理顺序。
    #[serde(default)]
    pub effects: Vec<EffectSlot>,
    /// 发送到辅助总线的支路（与主路由并行）。
    #[serde(default)]
    pub sends: Vec<Send>,
    /// 录音时把输入直接叠到输出上（软件监听）。
    ///
    /// 输入只有一路，所以整个工程只认第一条打开的轨：同时开两条不会听到两遍。
    #[serde(default)]
    pub monitor: bool,
    /// 监听增益，dB。上限写死在 [`MAX_MONITOR_DB`]：推高了会啸叫。
    #[serde(default = "default_monitor_db")]
    pub monitor_db: f32,
}

/// 监听增益的上限。0 dB 已经足够吵，再往上就是给自己找啸叫。
pub const MAX_MONITOR_DB: f32 = 0.0;

fn default_monitor_db() -> f32 {
    -6.0
}

impl Track {
    pub fn new(id: u64, name: impl Into<String>, kind: TrackKind) -> Self {
        Self {
            id,
            name: name.into(),
            clips: Vec::new(),
            gain_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            kind,
            output: None,
            effects: Vec::new(),
            sends: Vec::new(),
            monitor: false,
            monitor_db: default_monitor_db(),
        }
    }

    pub fn is_bus(&self) -> bool {
        self.kind == TrackKind::Bus
    }

    /// 这一轨现在的线性增益。已经算进静音 / 独奏，混音时直接乘。
    pub fn gain_factor(&self, any_solo: bool) -> f32 {
        let audible = !self.mute && (!any_solo || self.solo);
        if !audible {
            return 0.0;
        }
        fader_factor(self.gain_db)
    }

    /// 左右声道的平衡系数。`pan = 0` 时两边都是 1.0。
    pub fn balance(&self) -> (f32, f32) {
        balance_gains(self.pan)
    }

    /// 真正参与混音 / 导出的片段。
    ///
    /// 被搁下的 take 与长度未知（0）的片段都在这里被挡掉：前者是同一段内容的
    /// 另一个版本，放出来就是双份；后者还没探测清楚时长，混不了。
    pub fn audible_clips(&self) -> impl Iterator<Item = &Clip> {
        self.clips
            .iter()
            .filter(|clip| clip.length > 0 && clip.plays())
    }

    /// 轨道上所有可播片段的结束位置，给界面画长度用。
    pub fn end(&self) -> Frames {
        self.audible_clips()
            .map(Clip::end)
            .max()
            .unwrap_or_default()
    }

    /// 相邻片段的重叠区间，交叉淡化按这个算。
    ///
    /// 只看可播片段，所以同组 take 之间不会互相做交叉淡化：它们在时间线上
    /// 完全重合，同组里只有一条出声，没有任何东西需要交叉。
    ///
    /// 这是给界面画交叉淡化用的（它画的是未展开的整段）。混音器要走
    /// [`Track::overlaps_of`]，把 `Project::audible_clips()` 展开后的片段传进去。
    pub fn overlaps(&self) -> Vec<ClipOverlap> {
        Self::overlaps_of(&self.audible_clips().cloned().collect::<Vec<_>>())
    }

    /// 给定一组片段时的重叠区间。
    ///
    /// 混音器必须用这个：它手上的片段是 `Project::audible_clips()` 展开过的，
    /// 拼版接缝的重叠只存在于展开后的几何里，读本轨的原始片段永远算不出来。
    ///
    /// 只比较按起点排序后的相邻两段：三段首尾相接式的重叠，中间那段会和
    /// 前后各算一次，已经够用，不必处理更复杂的拓扑。
    pub fn overlaps_of(clips: &[Clip]) -> Vec<ClipOverlap> {
        let mut clips: Vec<&Clip> = clips.iter().collect();
        clips.sort_by_key(|clip| clip.start);

        let mut overlaps = Vec::new();
        for pair in clips.windows(2) {
            let (before, after) = (pair[0], pair[1]);
            // 后段起点落进前段区间才算重叠；后段整段都在前段里时取后段长度。
            let length = before.end().saturating_sub(after.start).min(after.length);
            if length > 0 {
                overlaps.push(ClipOverlap {
                    before: before.id,
                    after: after.id,
                    start: after.start,
                    length,
                });
            }
        }
        overlaps
    }
}

/// 同轨相邻片段的重叠区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipOverlap {
    /// 先开始的那段。
    pub before: u64,
    /// 后开始的那段。
    pub after: u64,
    /// 重叠起点（工程帧）。
    pub start: Frames,
    /// 重叠长度（工程帧）。
    pub length: Frames,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_track_is_an_audio_track_on_the_master() {
        let track = Track::new(1, "轨 1", TrackKind::Audio);
        assert!(!track.is_bus());
        assert_eq!(track.output, None, "默认直接送主总线");
        assert!(track.effects.is_empty() && track.sends.is_empty());
    }

    #[test]
    fn bus_tracks_report_their_kind() {
        assert!(Track::new(2, "总线", TrackKind::Bus).is_bus());
    }
}
