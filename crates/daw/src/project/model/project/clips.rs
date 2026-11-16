//! 片段与 take 组：放片段、录音归组、切分、挪动、删除。
//!
//! 片段结构一变（删 / 移 / 切）它所在 take 组的拼版区间就失效，因此这些动作
//! 统一先走 `drop_comp_for`：宁可退回「当前 take 整段播放」，也不要留一份
//! 指向旧位置的拼版。

use super::{Project, SPLIT_FADE};
use crate::edit;
use crate::project::{Clip, material_frames};
use crate::time::Frames;

use super::super::envelope;

impl Project {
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
}
