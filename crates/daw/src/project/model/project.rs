//! 工程的聚合根：持有轨道、标记、自动化，并负责跨对象校验。
//!
//! 校验只在加载时跑（`persist::load`），不做静默修补：工程有问题就该明确
//! 告诉用户，否则下次保存会把错误固化进文件。运行时的防御性断言由混音器自己负责。

use serde::{Deserialize, Serialize};

use super::automation::{AutomationLane, ParamTarget};
use super::clip::{
    Clip, MAX_PITCH, MAX_RATE, MIN_PITCH, MIN_RATE, material_frames, timeline_frames,
};
use super::effect::{EffectKind, EffectSlot, Send};
use super::envelope;
use super::marker::Marker;
use super::master::MasterBus;
use super::track::{Track, TrackKind};
use crate::edit;
use crate::time::Frames;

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

/// 总线嵌套上限。超过这个层数，工程本身就难看清了，链路延迟也越滚越大。
pub const MAX_BUS_DEPTH: usize = 10;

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
            next_id: 1,
        }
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

    pub fn remove_clip(&mut self, clip_id: u64) -> Option<Clip> {
        for track in &mut self.tracks {
            if let Some(index) = track.clips.iter().position(|clip| clip.id == clip_id) {
                return Some(track.clips.remove(index));
            }
        }
        None
    }

    /// 把片段挪到时间线的新起点。找不到返回 `false`。
    ///
    /// 允许和同轨别的片段重叠：这里不做磁吸也不做裁剪，冲突留给界面去提示。
    pub fn move_clip(&mut self, clip_id: u64, start: Frames) -> bool {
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

    /// 工程总长：最后一个片段的结束位置。没有片段时为 0。
    pub fn length(&self) -> Frames {
        self.tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .filter(|clip| clip.length > 0)
            .map(Clip::end)
            .max()
            .unwrap_or(0)
    }

    /// 只要有轨被独奏，其余轨都要静音。
    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|track| track.solo)
    }

    /// 加载工程后的图结构校验。任何一条不满足都拒绝加载，不静默修补。
    ///
    /// 覆盖：id 唯一且非 0、路由目标存在且确实是总线、路由图无环、
    /// 自动化目标能落到实际对象上、自动化点按时间有序、片段编辑自洽。
    pub fn validate(&self) -> Result<(), String> {
        self.check_ids()?;
        self.check_routing()?;
        self.check_depths()?;
        self.check_bus_clips()?;
        self.check_automation()?;
        self.check_time_fit()?;
        self.check_edits()?;
        Ok(())
    }

    /// 变速 / 变调：范围有限，手改 JSON 写成 0 或 1e9 都会让混音器算出荒唐的
    /// seek 位置或 WSOLA 跳距，加载时就拒绝。
    fn check_time_fit(&self) -> Result<(), String> {
        for track in &self.tracks {
            for clip in &track.clips {
                let what = format!("片段「{}」", clip.source.display());
                if !clip.rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&clip.rate) {
                    return Err(format!(
                        "{what}的播放速度 {} 超出 {MIN_RATE}–{MAX_RATE} 倍的范围",
                        clip.rate
                    ));
                }
                if !clip.pitch_semitones.is_finite()
                    || !(MIN_PITCH..=MAX_PITCH).contains(&clip.pitch_semitones)
                {
                    return Err(format!(
                        "{what}的变调 {} 超出 {MIN_PITCH}–{MAX_PITCH} 半音的范围",
                        clip.pitch_semitones
                    ));
                }
            }
        }
        Ok(())
    }

    /// 片段编辑：坐标、长度、缓存上限都得对得上。
    ///
    /// 这几个字段是手改 JSON 最容易写坏的：`length` 和 `edits` 不一致时，
    /// 听到的片段会比时间线上画的短一截，而且下一次保存会把错误固化下来。
    fn check_edits(&self) -> Result<(), String> {
        let cap = edit::max_source_frames(self.sample_rate);
        for track in &self.tracks {
            for clip in &track.clips {
                if !clip.has_edits() {
                    // 窗口只对切分过的片段有意义，没编辑却带窗口一定是手改坏了。
                    if clip.has_edit_window() {
                        return Err(format!(
                            "片段「{}」没有样本级编辑，却有切分窗口",
                            clip.source.display()
                        ));
                    }
                    continue;
                }
                let source_len = clip.source_frames();
                let what = format!("片段「{}」", clip.source.display());
                if clip.source_length == 0 {
                    return Err(format!("{what}有样本级编辑，却没记原始素材长度"));
                }
                if source_len > cap {
                    return Err(format!(
                        "{what}的素材超过 {} 秒，暂不支持样本级编辑（请先在时间线上切分）",
                        edit::MAX_EDIT_SECONDS
                    ));
                }
                edit::validate(&clip.edits, source_len)
                    .map_err(|reason| format!("{what}：{reason}"))?;
                let total = edit::logical_length(&clip.edits, source_len);
                let material = match clip.edit_window {
                    Some((start, end)) => {
                        if start >= end || end > total {
                            return Err(format!(
                                "{what}的切分窗口 {start}–{end} 超出编辑结果 {total} 帧"
                            ));
                        }
                        end - start
                    }
                    None => total,
                };
                let expected = timeline_frames(material, clip.rate);
                // 变速时素材帧 ↔ 时间线帧要取整，切分后的半段允许差 1 帧。
                let tolerance = if clip.rate == 1.0 { 0 } else { 1 };
                if clip.length.abs_diff(expected) > tolerance {
                    return Err(format!(
                        "{what}的时间线长度 {length} 与编辑结果 {expected} 不一致",
                        length = clip.length
                    ));
                }
            }
        }
        Ok(())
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

    fn check_ids(&self) -> Result<(), String> {
        let mut seen: Vec<u64> = Vec::new();
        for (what, id) in self.named_ids() {
            if id == 0 {
                return Err(format!("{what} 的 id 是 0，0 保留给「未选中」"));
            }
            if seen.contains(&id) {
                return Err(format!("id {id} 重复了（{what}），工程文件可能被手工改坏"));
            }
            seen.push(id);
        }
        Ok(())
    }

    fn check_routing(&self) -> Result<(), String> {
        for track in &self.tracks {
            if let Some(target) = track.output {
                self.check_bus_target(&track.name, target, "输出")?;
            }
            for send in &track.sends {
                self.check_bus_target(&track.name, send.target, "发送")?;
            }
            for slot in &track.effects {
                if let Some(source) = slot.params.sidechain {
                    if source == track.id {
                        return Err(format!("「{}」的侧链不能指向自己", track.name));
                    }
                    if self.track(source).is_none() {
                        return Err(format!("「{}」的侧链源 {source} 不存在", track.name));
                    }
                }
            }
        }

        let edges = self.routing_edges();
        if let Some(cycle) = find_cycle(&edges) {
            let path = cycle
                .iter()
                .map(|&index| format!("「{}」", self.tracks[index].name))
                .collect::<Vec<_>>()
                .join(" → ");
            return Err(format!("路由成环：{path}"));
        }
        Ok(())
    }

    fn check_bus_target(&self, owner: &str, target: u64, what: &str) -> Result<(), String> {
        match self.track(target) {
            None => Err(format!("轨道「{owner}」的{what}指向不存在的轨道 {target}")),
            Some(track) if !track.is_bus() => Err(format!(
                "轨道「{owner}」的{what}目标是「{}」，它不是总线轨",
                track.name
            )),
            Some(_) => Ok(()),
        }
    }

    /// 输出链的嵌套层数。超了就把工程结构搞得太绕，链路上的延迟也越滚越大。
    fn check_depths(&self) -> Result<(), String> {
        for track in &self.tracks {
            let mut depth = 0;
            let mut cursor = track.output;
            while let Some(id) = cursor {
                depth += 1;
                if depth > MAX_BUS_DEPTH {
                    return Err(format!(
                        "「{}」的输出嵌套超过 {MAX_BUS_DEPTH} 层",
                        track.name
                    ));
                }
                cursor = self.track(id).and_then(|next| next.output);
            }
        }
        Ok(())
    }

    /// 总线轨只汇总子轨，自己不能有片段。
    fn check_bus_clips(&self) -> Result<(), String> {
        for track in &self.tracks {
            if track.is_bus() && !track.clips.is_empty() {
                return Err(format!("「{}」是总线轨，不能持有片段", track.name));
            }
        }
        Ok(())
    }

    /// 路由图：下标是轨道下标，值是它的下游（输出目标 + 发送目标 + 侧链源）。
    ///
    /// 侧链也算一条边：侧链源必须先于使用它的轨处理，两边互相拿对方的信号
    /// 就成环了，拓扑序没法排。
    fn routing_edges(&self) -> Vec<Vec<usize>> {
        self.tracks
            .iter()
            .map(|track| {
                let sends = track.sends.iter().map(|send| send.target);
                let sidechains = track
                    .effects
                    .iter()
                    .filter_map(|slot| slot.params.sidechain);
                track
                    .output
                    .into_iter()
                    .chain(sends)
                    .chain(sidechains)
                    .filter_map(|target| self.tracks.iter().position(|item| item.id == target))
                    .collect()
            })
            .collect()
    }

    fn check_automation(&self) -> Result<(), String> {
        for lane in &self.automation {
            let Some(owner) = self.track(lane.target.owner_id) else {
                return Err(format!("自动化轨指向不存在的轨道 {}", lane.target.owner_id));
            };
            if lane.target.slot_id != 0
                && !owner
                    .effects
                    .iter()
                    .any(|slot| slot.id == lane.target.slot_id)
            {
                return Err(format!(
                    "自动化轨指向轨道「{}」上不存在的效果槽 {}",
                    owner.name, lane.target.slot_id
                ));
            }
            if lane
                .points
                .windows(2)
                .any(|pair| pair[0].position > pair[1].position)
            {
                return Err(format!(
                    "自动化轨 {} 的点没有按时间排序，曲线无法求值",
                    lane.id
                ));
            }
        }
        Ok(())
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    New,
    Open,
    Done,
}

/// 找一条路由环，返回成环的轨道下标（首尾相同）。没有环就返回 `None`。
fn find_cycle(edges: &[Vec<usize>]) -> Option<Vec<usize>> {
    let mut marks = vec![Mark::New; edges.len()];
    let mut stack = Vec::new();
    for node in 0..edges.len() {
        if marks[node] == Mark::New
            && let Some(cycle) = walk_routing(node, edges, &mut marks, &mut stack)
        {
            return Some(cycle);
        }
    }
    None
}

fn walk_routing(
    node: usize,
    edges: &[Vec<usize>],
    marks: &mut [Mark],
    stack: &mut Vec<usize>,
) -> Option<Vec<usize>> {
    marks[node] = Mark::Open;
    stack.push(node);
    for &next in &edges[node] {
        match marks[next] {
            Mark::New => {
                if let Some(cycle) = walk_routing(next, edges, marks, stack) {
                    return Some(cycle);
                }
            }
            Mark::Open => {
                // 回到还在栈上的点：栈里从它开始的那一段就是环。
                let start = stack.iter().position(|&item| item == next).unwrap_or(0);
                let mut cycle = stack[start..].to_vec();
                cycle.push(next);
                return Some(cycle);
            }
            Mark::Done => {}
        }
    }
    stack.pop();
    marks[node] = Mark::Done;
    None
}
