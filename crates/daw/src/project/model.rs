//! 工程 / 轨道 / 片段的纯数据模型。
//!
//! 这里不碰文件、不碰设备、不启动线程：只有数据与纯函数，方便单独测试。
//! 所有时间量都是**工程采样率下的帧**；片段的 `offset` 也是，换算成源文件帧
//! 是播放器的事，不是模型的事。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::time::Frames;

/// 工程文件格式版本。
///
/// 只增字段不改语义时不用动这个数（`serde(default)` 能兼容旧文件）；
/// 删字段、改字段含义时才 +1，加载时拒绝比自己新的文件。
pub const FORMAT_VERSION: u32 = 1;

/// 增益的合法范围，导入与界面都按这个夹取。
pub const MIN_GAIN_DB: f32 = -60.0;
pub const MAX_GAIN_DB: f32 = 24.0;

/// 切分时在切点两侧各留的淡化长度（帧）。
///
/// 硬切是个阶跃，会在频谱上铺开一片「咔嗒」；5 ms 的斜坡听不出来，
/// 又足够把阶跃磨掉。按固定帧数而不是秒，是为了让模型不依赖采样率。
const SPLIT_FADE: Frames = 240;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// 工程采样率。一旦建好就不再变：改它意味着所有素材要重采样一遍。
    pub sample_rate: u32,
    #[serde(default)]
    pub tracks: Vec<Track>,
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
            next_id: 1,
        }
    }

    /// 新工程的默认采样率。和播放内核的默认设备率一致，减少一次重采样。
    pub fn default_rate() -> u32 {
        48_000
    }

    pub fn add_track(&mut self, name: impl Into<String>) -> u64 {
        let id = self.take_id();
        self.tracks.push(Track {
            id,
            name: name.into(),
            clips: Vec::new(),
            gain_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
        });
        id
    }

    /// 往轨道上放一个片段。`clip.id` 会被重新分配，调用方不用关心。
    pub fn add_clip(&mut self, track_id: u64, mut clip: Clip) -> Option<u64> {
        let id = self.take_id();
        clip.id = id;
        let track = self.tracks.iter_mut().find(|track| track.id == track_id)?;
        track.clips.push(clip);
        Some(id)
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
        if !self.tracks.iter().any(|track| track.id == track_id) {
            return false;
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
        let new_id = self.take_id();

        let mut right = clip.clone();
        right.id = new_id;
        right.start = at;
        // 右半段要从素材里「切点对应」的位置接着读，不是从头。
        right.offset = clip.offset + left_length;
        right.length = clip.length - left_length;
        right.fade_in = SPLIT_FADE.min(right.length / 2);
        // 外侧淡化跟着半段缩：900 帧的淡出不能挂在只剩 700 帧的右段上。
        right.fade_out = right.fade_out.min(right.length);

        let left = &mut self.tracks[track_index].clips[clip_index];
        left.length = left_length;
        left.fade_in = left.fade_in.min(left_length);
        left.fade_out = SPLIT_FADE.min(left_length / 2);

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

    /// 读盘后修补发号器：旧文件或手改过的文件可能让 `next_id` 落后于实际 id。
    pub(crate) fn repair_ids(&mut self) {
        let max = self
            .tracks
            .iter()
            .map(|track| track.id)
            .chain(
                self.tracks
                    .iter()
                    .flat_map(|track| track.clips.iter().map(|clip| clip.id)),
            )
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
}

impl Track {
    /// 这一轨现在的线性增益。已经算进静音 / 独奏，混音时直接乘。
    pub fn gain_factor(&self, any_solo: bool) -> f32 {
        let audible = !self.mute && (!any_solo || self.solo);
        if !audible {
            return 0.0;
        }
        db_to_factor(self.gain_db)
    }

    /// 左右声道的平衡系数。`pan = 0` 时两边都是 1.0。
    pub fn balance(&self) -> (f32, f32) {
        balance_gains(self.pan)
    }

    /// 轨道上所有片段的结束位置，给界面画长度用。
    pub fn end(&self) -> Frames {
        self.clips.iter().map(Clip::end).max().unwrap_or_default()
    }

    /// 相邻片段的重叠区间，交叉淡化按这个算。
    ///
    /// 只比较按起点排序后的相邻两段：三段首尾相接式的重叠，中间那段会和
    /// 前后各算一次，已经够用，不必处理更复杂的拓扑。
    pub fn overlaps(&self) -> Vec<ClipOverlap> {
        let mut clips: Vec<&Clip> = self.clips.iter().filter(|clip| clip.length > 0).collect();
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub source: PathBuf,
    /// 在时间线上的起点（工程帧）。
    pub start: Frames,
    /// 从素材内部第几帧开始取（工程帧，播放时再按源采样率换算）。
    #[serde(default)]
    pub offset: Frames,
    /// 时长（工程帧）。0 表示还没探测出来，这种片段不参与混音。
    #[serde(default)]
    pub length: Frames,
    /// 淡入长度（工程帧），从片段起点算。
    #[serde(default)]
    pub fade_in: Frames,
    /// 淡出长度（工程帧），从片段末尾往前算。
    #[serde(default)]
    pub fade_out: Frames,
    #[serde(default)]
    pub gain_db: f32,
}

impl Clip {
    pub fn new(source: PathBuf, start: Frames, length: Frames) -> Self {
        Self {
            id: 0,
            source,
            start,
            offset: 0,
            length,
            fade_in: 0,
            fade_out: 0,
            gain_db: 0.0,
        }
    }

    pub fn end(&self) -> Frames {
        self.start.saturating_add(self.length)
    }

    pub fn gain_factor(&self) -> f32 {
        db_to_factor(self.gain_db)
    }

    /// 片段内第 `position` 帧的淡入淡出系数。
    ///
    /// 和导出路径的语义保持一致：两端同时生效时取更小的那个，交叉处不会叠成台阶。
    pub fn fade_factor(&self, position: Frames) -> f32 {
        let mut factor = 1.0f32;
        if self.fade_in > 0 && position < self.fade_in {
            factor = factor.min(position as f32 / self.fade_in as f32);
        }
        if self.fade_out > 0 {
            let remaining = self.length.saturating_sub(position);
            if remaining < self.fade_out {
                factor = factor.min(remaining as f32 / self.fade_out as f32);
            }
        }
        factor.clamp(0.0, 1.0)
    }
}

pub fn db_to_factor(db: f32) -> f32 {
    10f32.powf(db.clamp(MIN_GAIN_DB, MAX_GAIN_DB) / 20.0)
}

/// 立体声平衡。返回 `(左, 右)`。
///
/// 用平衡而不是等功率声像：音频轨本身已经是立体声，居中时应该原样通过，
/// 等功率会让「没动过声像」的轨平白低 3 dB。
pub fn balance_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    let left = if pan > 0.0 { 1.0 - pan } else { 1.0 };
    let right = if pan < 0.0 { 1.0 + pan } else { 1.0 };
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        Project::new("测试工程", 48_000)
    }

    #[test]
    fn empty_project_has_no_length() {
        assert_eq!(project().length(), 0);
    }

    #[test]
    fn length_is_the_last_clip_end() {
        let mut project = project();
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new("a.wav".into(), 0, 48_000));
        project.add_clip(track, Clip::new("b.wav".into(), 96_000, 24_000));
        assert_eq!(project.length(), 120_000);
    }

    #[test]
    fn zero_length_clips_do_not_count() {
        let mut project = project();
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new("a.wav".into(), 0, 0));
        assert_eq!(project.length(), 0);
    }

    #[test]
    fn ids_are_unique_across_tracks_and_clips() {
        let mut project = project();
        let first = project.add_track("轨 1");
        let second = project.add_track("轨 2");
        let clip_a = project
            .add_clip(first, Clip::new("a.wav".into(), 0, 1))
            .unwrap();
        let clip_b = project
            .add_clip(second, Clip::new("b.wav".into(), 0, 1))
            .unwrap();
        let mut ids = vec![first, second, clip_a, clip_b];
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 4);
    }

    #[test]
    fn muted_or_filtered_tracks_are_silent() {
        let mut project = project();
        let first = project.add_track("轨 1");
        let second = project.add_track("轨 2");

        let track = project.track_mut(second).unwrap();
        track.solo = true;
        assert!(project.any_solo());

        assert_eq!(project.track(first).unwrap().gain_factor(true), 0.0);
        assert!(project.track(second).unwrap().gain_factor(true) > 0.0);

        let track = project.track_mut(second).unwrap();
        track.mute = true;
        assert_eq!(track.gain_factor(true), 0.0);

        let track = project.track_mut(first).unwrap();
        track.solo = true;
        track.mute = false;
        assert!(track.gain_factor(false) > 0.0);
    }

    #[test]
    fn zero_db_is_unity_gain() {
        assert!((db_to_factor(0.0) - 1.0).abs() < 1e-6);
        assert!(db_to_factor(-6.0) < 1.0);
        assert!(db_to_factor(6.0) > 1.0);
    }

    #[test]
    fn balance_centre_passes_both_channels() {
        assert_eq!(balance_gains(0.0), (1.0, 1.0));
        assert_eq!(balance_gains(-1.0), (1.0, 0.0));
        assert_eq!(balance_gains(1.0), (0.0, 1.0));
        let (left, right) = balance_gains(0.5);
        assert!((left - 0.5).abs() < 1e-6);
        assert_eq!(right, 1.0);
    }

    #[test]
    fn fade_in_rises_and_fade_out_falls() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.fade_in = 100;
        clip.fade_out = 100;
        assert_eq!(clip.fade_factor(0), 0.0);
        assert!((clip.fade_factor(50) - 0.5).abs() < 1e-6);
        assert_eq!(clip.fade_factor(500), 1.0);
        assert!((clip.fade_factor(950) - 0.5).abs() < 1e-6);
        assert_eq!(clip.fade_factor(1000), 0.0);
    }

    #[test]
    fn fades_longer_than_the_clip_still_stay_in_range() {
        let mut clip = Clip::new("a.wav".into(), 0, 100);
        clip.fade_in = 500;
        clip.fade_out = 500;
        for position in 0..=clip.length {
            let factor = clip.fade_factor(position);
            assert!((0.0..=1.0).contains(&factor), "越界：{factor}");
        }
    }

    #[test]
    fn move_clip_changes_only_the_start() {
        let mut project = project();
        let track = project.add_track("轨 1");
        let clip_id = project
            .add_clip(track, Clip::new("a.wav".into(), 100, 500))
            .unwrap();

        assert!(project.move_clip(clip_id, 900));
        let clip = &project.track(track).unwrap().clips[0];
        assert_eq!(clip.start, 900);
        assert_eq!(clip.length, 500);
        assert_eq!(project.length(), 1400);

        assert!(!project.move_clip(9999, 0));
    }

    #[test]
    fn clip_can_move_across_tracks() {
        let mut project = project();
        let first = project.add_track("轨 1");
        let second = project.add_track("轨 2");
        let clip_id = project
            .add_clip(first, Clip::new("a.wav".into(), 100, 500))
            .unwrap();

        assert!(project.move_clip_to_track(clip_id, second, 3000));
        assert!(project.track(first).unwrap().clips.is_empty());
        let moved = &project.track(second).unwrap().clips[0];
        assert_eq!(moved.id, clip_id);
        assert_eq!(moved.start, 3000);
        assert_eq!(moved.length, 500);

        // 目标轨不存在时什么都不改，片段不能凭空消失。
        assert!(!project.move_clip_to_track(clip_id, 9999, 0));
        assert_eq!(project.track(second).unwrap().clips.len(), 1);
    }

    #[test]
    fn split_keeps_both_halves_contiguous() {
        let mut project = project();
        let track = project.add_track("轨 1");
        let mut original = Clip::new("a.wav".into(), 1000, 4000);
        original.offset = 200;
        original.fade_in = 100;
        original.fade_out = 100;
        let clip_id = project.add_clip(track, original).unwrap();

        let right_id = project.split_clip(clip_id, 2500).unwrap();
        let clips = &project.track(track).unwrap().clips;
        assert_eq!(clips.len(), 2);

        let left = &clips[0];
        let right = &clips[1];
        assert_eq!(left.start, 1000);
        assert_eq!(left.length, 1500);
        assert_eq!(left.end(), right.start);
        // 右半段接着素材的 1200 帧往下读（200 + 1500）。
        assert_eq!(right.offset, 200 + 1500);
        assert_eq!(right.length, 2500);
        assert_eq!(right.start, 2500);
        assert_eq!(right.id, right_id);

        // 切点两侧各留一小段斜坡，避免硬切的咔嗒声。
        assert_eq!(left.fade_out, SPLIT_FADE);
        assert_eq!(right.fade_in, SPLIT_FADE);
        // 外侧的淡化保留。
        assert_eq!(left.fade_in, 100);
        assert_eq!(right.fade_out, 100);
    }

    #[test]
    fn split_fade_never_exceeds_the_shorter_half() {
        let mut project = project();
        let track = project.add_track("轨 1");
        let clip_id = project
            .add_clip(track, Clip::new("a.wav".into(), 0, 100))
            .unwrap();
        project.split_clip(clip_id, 50).unwrap();

        let clips = &project.track(track).unwrap().clips;
        // 50 帧的一半是 25，比 240 短，淡化必须跟着缩。
        assert_eq!(clips[0].fade_out, 25);
        assert_eq!(clips[1].fade_in, 25);
    }

    #[test]
    fn split_clamps_outer_fades_to_each_half() {
        let mut project = project();
        let track = project.add_track("轨 1");
        let mut original = Clip::new("a.wav".into(), 0, 1000);
        // 两端的淡化都盖住了整个片段，切完后各自只能落在自己那半段里。
        original.fade_in = 900;
        original.fade_out = 900;
        let clip_id = project.add_clip(track, original).unwrap();

        project.split_clip(clip_id, 300).unwrap();

        let clips = &project.track(track).unwrap().clips;
        assert_eq!(clips[0].fade_in, 300);
        assert_eq!(clips[1].fade_out, 700);
    }

    #[test]
    fn overlapping_clips_report_the_crossfade_span() {
        let mut project = project();
        let track = project.add_track("轨 1");
        let first = project
            .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
            .unwrap();
        let second = project
            .add_clip(track, Clip::new("b.wav".into(), 800, 1000))
            .unwrap();

        let overlaps = project.track(track).unwrap().overlaps();
        assert_eq!(overlaps.len(), 1);
        assert_eq!(overlaps[0].before, first);
        assert_eq!(overlaps[0].after, second);
        assert_eq!(overlaps[0].start, 800);
        assert_eq!(overlaps[0].length, 200);
    }

    #[test]
    fn clips_that_only_touch_do_not_crossfade() {
        let mut project = project();
        let track = project.add_track("轨 1");
        project
            .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
            .unwrap();
        project
            .add_clip(track, Clip::new("b.wav".into(), 1000, 500))
            .unwrap();

        assert!(project.track(track).unwrap().overlaps().is_empty());
    }

    #[test]
    fn a_clip_inside_another_is_clamped_to_its_own_length() {
        let mut project = project();
        let track = project.add_track("轨 1");
        project
            .add_clip(track, Clip::new("a.wav".into(), 0, 4000))
            .unwrap();
        project
            .add_clip(track, Clip::new("b.wav".into(), 500, 1000))
            .unwrap();

        let overlaps = project.track(track).unwrap().overlaps();
        assert_eq!(overlaps.len(), 1);
        // 后段整段都在前段里，重叠长度只能是后段自己的长度。
        assert_eq!(overlaps[0].length, 1000);
    }

    #[test]
    fn split_outside_the_clip_does_nothing() {
        let mut project = project();
        let track = project.add_track("轨 1");
        let clip_id = project
            .add_clip(track, Clip::new("a.wav".into(), 1000, 4000))
            .unwrap();

        assert!(project.split_clip(clip_id, 1000).is_none());
        assert!(project.split_clip(clip_id, 5000).is_none());
        assert!(project.split_clip(clip_id, 0).is_none());
        assert_eq!(project.track(track).unwrap().clips.len(), 1);
    }

    #[test]
    fn split_then_move_keeps_ids_unique() {
        let mut project = project();
        let track = project.add_track("轨 1");
        let clip_id = project
            .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
            .unwrap();
        let right = project.split_clip(clip_id, 400).unwrap();

        assert!(project.move_clip(right, 800));
        let ids: Vec<u64> = project
            .track(track)
            .unwrap()
            .clips
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn repair_ids_moves_the_counter_past_existing_ids() {
        let mut project = project();
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new("a.wav".into(), 0, 1));
        project.next_id = 1;
        project.repair_ids();
        let new_id = project.add_track("轨 2");
        assert!(new_id > track);
    }
}
