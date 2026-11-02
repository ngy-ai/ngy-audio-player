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

    pub fn track(&self, track_id: u64) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == track_id)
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
        self.clips
            .iter()
            .map(Clip::end)
            .max()
            .unwrap_or_default()
    }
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
        let clip_a = project.add_clip(first, Clip::new("a.wav".into(), 0, 1)).unwrap();
        let clip_b = project.add_clip(second, Clip::new("b.wav".into(), 0, 1)).unwrap();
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
