//! 工程的聚合根：持有轨道、标记、自动化，负责增删改与查找。
//!
//! 跨对象校验在 [`validate`] 子模块里，只在加载时跑（`persist::load`），
//! 不做静默修补：工程有问题就该明确告诉用户，否则下次保存会把错误固化进文件。
//! 运行时的防御性断言由混音器自己负责。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::automation::{AutomationLane, ParamTarget};
use super::clip::{Clip, material_frames};
use super::effect::{EffectKind, EffectSlot, Send};
use super::envelope;
use super::marker::Marker;
use super::master::MasterBus;
use super::track::{Track, TrackKind};
use crate::edit;
use crate::time::{Frames, seconds_to_frames};

mod comp;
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

    pub fn add_track(&mut self, name: impl Into<String>) -> u64 {
        let id = self.take_id();
        self.tracks.push(Track::new(id, name, TrackKind::Audio));
        id
    }

    /// 加一条总线轨（编组 / 辅助）。它不持有片段，只汇总子轨。
    pub fn add_bus(&mut self, name: impl Into<String>) -> u64 {
        let id = self.take_id();
        self.tracks.push(Track::new(id, name, TrackKind::Bus));
        id
    }

    /// 往轨道上放一个片段。`clip.id` 会被重新分配，调用方不用关心。
    ///
    /// 总线轨不持有片段：它只汇总子轨，放片段进去没有语义。
    pub fn add_clip(&mut self, track_id: u64, mut clip: Clip) -> Option<u64> {
        let track = self.tracks.iter().find(|track| track.id == track_id)?;
        if track.is_bus() {
            return None;
        }
        let id = self.take_id();
        clip.id = id;
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        track.clips.push(clip);
        Some(id)
    }

    /// 登记一条录音 take：同轨、同起点的录音自动归为一组。
    ///
    /// 第一遍不进组——只有一条时没有「挑哪遍」的问题；第二遍起归组，老的那条
    /// 被搁下，新录的成为当前 take。组号就用组里第一条的 id：它已经小于发号器，
    /// 复用不会和之后发的号撞上。
    pub fn add_take(&mut self, track_id: u64, mut clip: Clip) -> Option<u64> {
        if self
            .tracks
            .iter()
            .find(|track| track.id == track_id)?
            .is_bus()
        {
            return None;
        }
        // 走这条路进来的都是录音，别让调用方忘了打标记，否则第二遍就不归组。
        clip.take = true;
        // 只认「录音片段 + 同一起点」：手动拖出来的同区间片段不该被吞进组里。
        let previous = self
            .tracks
            .iter()
            .find(|track| track.id == track_id)?
            .clips
            .iter()
            .find(|other| other.take && other.start == clip.start)
            .map(|other| (other.id, other.take_group));

        if let Some((first_id, group)) = previous {
            let group = group.unwrap_or(first_id);
            clip.take_group = Some(group);
            clip.take_active = true;
            let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
            for other in &mut track.clips {
                // 组里第一条可能还没组号，顺手补上。
                if other.id == group || other.take_group == Some(group) {
                    other.take_group = Some(group);
                    other.take_active = false;
                }
            }
        } else {
            clip.take_group = None;
            clip.take_active = true;
        }
        self.add_clip(track_id, clip)
    }

    /// 切到同组里的另一条 take。`false` 表示这条不在任何组里。
    pub fn set_active_take(&mut self, clip_id: u64) -> bool {
        let Some(group) = self.clip(clip_id).and_then(|clip| clip.take_group) else {
            return false;
        };
        for track in &mut self.tracks {
            if !track
                .clips
                .iter()
                .any(|clip| clip.take_group == Some(group))
            {
                continue;
            }
            for clip in track
                .clips
                .iter_mut()
                .filter(|clip| clip.take_group == Some(group))
            {
                clip.take_active = clip.id == clip_id;
            }
            return true;
        }
        false
    }

    /// 同轨里和这条同组的所有 take，按加入顺序（也就是录制顺序）返回。
    pub fn takes_of(&self, clip_id: u64) -> Vec<&Clip> {
        let Some(clip) = self.clip(clip_id) else {
            return Vec::new();
        };
        let Some(group) = clip.take_group else {
            return Vec::new();
        };
        self.tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .filter(|other| other.take_group == Some(group))
            .collect()
    }

    /// 往轨道插入链末尾加一个效果槽。
    pub fn add_effect(&mut self, track_id: u64, kind: EffectKind) -> Option<u64> {
        if !self.tracks.iter().any(|track| track.id == track_id) {
            return None;
        }
        let id = self.take_id();
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        track.effects.push(EffectSlot::new(id, kind));
        Some(id)
    }

    /// 删掉轨道上的一个效果槽，并清掉指向它的自动化轨。
    ///
    /// 槽没了，那条曲线就没有可求值的对象：留着它下次加载会被 `validate` 拦下，
    /// 用户再打开工程就成了一份「坏文件」。返回被一并清掉的自动化轨条数，
    /// 界面要据此提示，不能默默少东西。
    pub fn remove_effect(&mut self, track_id: u64, slot_id: u64) -> Option<usize> {
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        let index = track.effects.iter().position(|slot| slot.id == slot_id)?;
        track.effects.remove(index);

        let before = self.automation.len();
        // `slot_id` 为 0 的是轨道级参数，不该被这条规则波及。
        self.automation
            .retain(|lane| lane.target.owner_id != track_id || lane.target.slot_id != slot_id);
        Some(before - self.automation.len())
    }

    /// 给轨道加一条发送。
    pub fn add_send(
        &mut self,
        track_id: u64,
        target: u64,
        gain_db: Option<f32>,
        pre_fader: bool,
    ) -> Option<u64> {
        if !self.tracks.iter().any(|track| track.id == track_id) {
            return None;
        }
        let id = self.take_id();
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        track.sends.push(Send::new(id, target, gain_db, pre_fader));
        Some(id)
    }

    /// 往主总线的插入链末尾加一个效果槽。
    pub fn add_master_effect(&mut self, kind: EffectKind) -> u64 {
        let id = self.take_id();
        self.master.effects.push(EffectSlot::new(id, kind));
        id
    }

    pub fn master_mut(&mut self) -> &mut MasterBus {
        &mut self.master
    }

    /// 在 `position` 打一个标记。
    pub fn add_marker(&mut self, position: Frames, name: impl Into<String>) -> u64 {
        let id = self.take_id();
        self.markers.push(Marker::new(id, position, name));
        id
    }

    /// 按 id 找标记。标记和片段 / 曲线共用一套发号器，全工程唯一。
    pub fn marker(&self, id: u64) -> Option<&Marker> {
        self.markers.iter().find(|marker| marker.id == id)
    }

    pub fn marker_mut(&mut self, id: u64) -> Option<&mut Marker> {
        self.markers.iter_mut().find(|marker| marker.id == id)
    }

    /// 删标记。`false` 表示 id 不存在，界面据此决定要不要压撤销栈。
    pub fn remove_marker(&mut self, id: u64) -> bool {
        let Some(index) = self.markers.iter().position(|marker| marker.id == id) else {
            return false;
        };
        self.markers.remove(index);
        true
    }

    /// 改名。空名字是合法的，等同「未命名」，界面会显示「标记」。
    pub fn rename_marker(&mut self, id: u64, name: impl Into<String>) -> bool {
        let Some(marker) = self.marker_mut(id) else {
            return false;
        };
        marker.name = name.into();
        true
    }

    /// 改位置。一律用工程帧；越界由界面在像素换算那层夹住。
    pub fn set_marker_position(&mut self, id: u64, position: Frames) -> bool {
        let Some(marker) = self.marker_mut(id) else {
            return false;
        };
        marker.position = position;
        true
    }

    /// 为一个参数建一条自动化轨。
    pub fn add_automation(&mut self, target: ParamTarget) -> u64 {
        let id = self.take_id();
        self.automation.push(AutomationLane::new(id, target));
        id
    }

    /// 片段结构一变，它所在 take 组的拼版区间就失效：绝对帧已经对不上了。
    /// 宁可退回当前 take 整段播放，也不要留一份听上去莫名其妙的旧拼版。
    fn drop_comp_for(&mut self, clip_id: u64) {
        if let Some(group) = self.clip(clip_id).and_then(|clip| clip.take_group) {
            self.comps.remove(&group);
        }
        self.prune_comps();
    }

    pub fn remove_clip(&mut self, clip_id: u64) -> Option<Clip> {
        self.drop_comp_for(clip_id);
        for track in &mut self.tracks {
            if let Some(index) = track.clips.iter().position(|clip| clip.id == clip_id) {
                let removed = track.clips.remove(index);
                // 删掉的正是当前 take：让同组最后一条顶上，否则这段就哑了。
                if removed.take_active
                    && let Some(group) = removed.take_group
                    && let Some(next) = track
                        .clips
                        .iter_mut()
                        .rev()
                        .find(|clip| clip.take_group == Some(group))
                {
                    next.take_active = true;
                }
                return Some(removed);
            }
        }
        None
    }

    /// 把片段挪到时间线的新起点。找不到返回 `false`。
    ///
    /// 允许和同轨别的片段重叠：这里不做磁吸也不做裁剪，冲突留给界面去提示。
    pub fn move_clip(&mut self, clip_id: u64, start: Frames) -> bool {
        self.drop_comp_for(clip_id);
        for track in &mut self.tracks {
            if let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == clip_id) {
                clip.start = start;
                return true;
            }
        }
        false
    }

    /// 把片段挪到 `track_id` 轨的 `start` 帧。目标轨不存在时返回 `false`，
    /// 片段留在原地——不能因为拖到一个已经被删掉的轨上就把片段弄丢。
    pub fn move_clip_to_track(&mut self, clip_id: u64, track_id: u64, start: Frames) -> bool {
        self.drop_comp_for(clip_id);
        match self.tracks.iter().find(|track| track.id == track_id) {
            Some(track) if !track.is_bus() => {}
            // 目标轨不存在，或者是个不持有片段的总线轨：片段留在原地。
            _ => return false,
        }

        let mut found = None;
        for track in &mut self.tracks {
            if let Some(index) = track.clips.iter().position(|clip| clip.id == clip_id) {
                found = Some(track.clips.remove(index));
                break;
            }
        }
        let Some(mut clip) = found else {
            return false;
        };

        clip.start = start;
        if let Some(target) = self.tracks.iter_mut().find(|track| track.id == track_id) {
            target.clips.push(clip);
            true
        } else {
            false
        }
    }

    /// 在绝对帧 `at` 把片段切成两段，返回右半段的新 id。
    ///
    /// `at` 必须严格落在片段内部，边界上切没有意义。
    /// 切点两侧各留一小段斜坡（[`SPLIT_FADE`]），避免硬切的咔嗒声；
    /// 外侧原有的淡入淡出保留，但不能超过分到的那半段本身。
    pub fn split_clip(&mut self, clip_id: u64, at: Frames) -> Option<u64> {
        self.drop_comp_for(clip_id);
        let (track_index, clip_index) =
            self.tracks
                .iter()
                .enumerate()
                .find_map(|(track_index, track)| {
                    track
                        .clips
                        .iter()
                        .position(|clip| clip.id == clip_id)
                        .map(|clip_index| (track_index, clip_index))
                })?;

        let clip = self.tracks[track_index].clips[clip_index].clone();
        if at <= clip.start || at >= clip.end() {
            return None;
        }

        let left_length = at - clip.start;
        // 切点按时间线给，素材侧要按倍速换算；两半相加仍是整段素材。
        let material_cut = material_frames(left_length, clip.rate);
        let edited_len = edit::logical_length(&clip.edits, clip.source_frames());
        let (window_start, window_end) = clip.edit_window.unwrap_or((0, edited_len));
        let cut = window_start.saturating_add(material_cut).min(window_end);
        let new_id = self.take_id();

        let mut right = clip.clone();
        right.id = new_id;
        right.start = at;
        if clip.has_edits() {
            // 有样本级编辑时不改 `offset`（编辑坐标相对它），两半共用同一份
            // 操作列表，各自只截取编辑结果的一段。规范化这类要测整段电平的
            // 操作因此仍有同一个系数，切开后拼起来与切分前逐样本相同。
            right.edit_window = Some((cut, window_end));
        } else {
            // 右半段要从素材里「切点对应」的位置接着读，不是从头。
            right.offset = clip.offset + material_cut;
        }
        right.length = clip.length - left_length;
        right.fade_in = SPLIT_FADE.min(right.length / 2);
        // 外侧淡化跟着半段缩：900 帧的淡出不能挂在只剩 700 帧的右段上。
        right.fade_out = right.fade_out.min(right.length);

        // 包络按切点分给两段，各自保留自己那部分；切点处补插值点，
        // 否则两段都按端点值延展，切完立刻多一个跳变。
        let (left_envelope, right_envelope) = envelope::split(&clip.envelope, left_length);
        right.envelope = right_envelope;

        let left = &mut self.tracks[track_index].clips[clip_index];
        left.length = left_length;
        if clip.has_edits() {
            left.edit_window = Some((window_start, cut));
        }
        left.fade_in = left.fade_in.min(left_length);
        left.fade_out = SPLIT_FADE.min(left_length / 2);
        left.envelope = left_envelope;

        self.tracks[track_index].clips.insert(clip_index + 1, right);
        Some(new_id)
    }

    pub fn track(&self, track_id: u64) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == track_id)
    }

    pub fn clip(&self, clip_id: u64) -> Option<&Clip> {
        self.tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .find(|clip| clip.id == clip_id)
    }

    pub fn clip_mut(&mut self, clip_id: u64) -> Option<&mut Clip> {
        self.tracks
            .iter_mut()
            .flat_map(|track| track.clips.iter_mut())
            .find(|clip| clip.id == clip_id)
    }

    pub fn track_mut(&mut self, track_id: u64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|track| track.id == track_id)
    }

    /// 改一条轨的输出目标。编辑时就要挡掉成环与过深的嵌套：
    /// 只在加载时校验的话，用户能点出一个坏工程，再存盘就固化下来了。
    pub fn set_track_output(&mut self, track_id: u64, output: Option<u64>) -> Result<(), String> {
        let Some(track) = self.track(track_id) else {
            return Err(format!("轨道 {track_id} 不存在"));
        };
        let name = track.name.clone();

        if let Some(target) = output {
            if target == track_id {
                return Err(format!("「{name}」不能输出到自己"));
            }
            let Some(bus) = self.track(target) else {
                return Err(format!("目标轨道 {target} 不存在"));
            };
            if !bus.is_bus() {
                return Err(format!("「{}」不是总线轨，不能作为输出目标", bus.name));
            }
            // 从目标往下游走，碰到自己就是要成环。
            let mut cursor = Some(target);
            while let Some(id) = cursor {
                if id == track_id {
                    return Err(format!("这条连接会绕回来：「{name}」的输出链上出现了自己"));
                }
                cursor = self.track(id).and_then(|next| next.output);
            }
        }

        let previous = track.output;
        if let Some(track) = self.track_mut(track_id) {
            track.output = output;
        }
        if let Err(error) = self.check_depths() {
            if let Some(track) = self.track_mut(track_id) {
                track.output = previous;
            }
            return Err(error);
        }
        Ok(())
    }

    /// 这一块哪些轨应当出声。
    ///
    /// 独奏沿路由双向传播：独奏子轨要带上它经过的总线（否则子轨独奏后一路
    /// 被静音的总线掐掉），独奏总线要带上它的全部子轨。静音永远优先。
    pub fn audible(&self) -> Vec<bool> {
        let count = self.tracks.len();
        if !self.any_solo() {
            return self.tracks.iter().map(|track| !track.mute).collect();
        }

        let mut marked = vec![false; count];
        let output_index = |id: u64| self.tracks.iter().position(|track| track.id == id);

        // 独奏轨以及它的下游（总线、发送过去的辅助总线）都算出声。
        for (index, track) in self.tracks.iter().enumerate() {
            if !track.solo {
                continue;
            }
            // 用待处理栈而不是单链游标：发送是第二条边，走岔路时不能漏。
            let mut pending = vec![index];
            while let Some(node) = pending.pop() {
                // 走到已经标过的点就停：既能提前收工，也防住意外成环时死循环。
                if marked[node] {
                    continue;
                }
                marked[node] = true;
                if let Some(next) = self.tracks[node].output.and_then(output_index) {
                    pending.push(next);
                }
                for send in &self.tracks[node].sends {
                    if let Some(target) = output_index(send.target) {
                        pending.push(target);
                    }
                }
            }
        }

        // 被独奏的总线，它上游的所有轨也跟着出声。
        for (index, track) in self.tracks.iter().enumerate() {
            if !track.solo || !track.is_bus() {
                continue;
            }
            for (candidate, track) in self.tracks.iter().enumerate() {
                let mut cursor = track.output.and_then(output_index);
                while let Some(node) = cursor {
                    if node == index {
                        marked[candidate] = true;
                        break;
                    }
                    cursor = self.tracks[node].output.and_then(output_index);
                }
            }
        }

        self.tracks
            .iter()
            .enumerate()
            .map(|(index, track)| !track.mute && marked[index])
            .collect()
    }

    /// 工程总长：最后一个可播片段的结束位置。没有片段时为 0。
    ///
    /// 只看可播片段：被搁下的 take 再长也不该把工程（以及导出范围）撑长。
    pub fn length(&self) -> Frames {
        self.tracks.iter().map(Track::end).max().unwrap_or(0)
    }

    /// 只要有轨被独奏，其余轨都要静音。
    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|track| track.solo)
    }

    /// 所有对象的 `(说明, id)`，查重与修发号共用。
    fn named_ids(&self) -> Vec<(String, u64)> {
        let mut ids = Vec::new();
        for track in &self.tracks {
            ids.push((format!("轨道「{}」", track.name), track.id));
            for clip in &track.clips {
                ids.push((format!("轨道「{}」的片段", track.name), clip.id));
            }
            for slot in &track.effects {
                ids.push((format!("轨道「{}」的效果槽", track.name), slot.id));
            }
            for send in &track.sends {
                ids.push((format!("轨道「{}」的发送", track.name), send.id));
            }
        }
        for slot in &self.master.effects {
            ids.push(("主总线的效果槽".to_string(), slot.id));
        }
        for lane in &self.automation {
            ids.push(("自动化轨".to_string(), lane.id));
        }
        for marker in &self.markers {
            ids.push((format!("标记「{}」", marker.name), marker.id));
        }
        ids
    }

    /// 读盘后修补发号器：旧文件或手改过的文件可能让 `next_id` 落后于实际 id。
    pub(crate) fn repair_ids(&mut self) {
        let max = self
            .named_ids()
            .iter()
            .map(|(_, id)| *id)
            .max()
            .unwrap_or(0);
        if self.next_id <= max {
            self.next_id = max + 1;
        }
    }

    fn take_id(&mut self) -> u64 {
        // 0 是保留值：界面上常拿 0 当「没有选中」。
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }
}
