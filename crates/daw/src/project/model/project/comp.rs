//! take 组的分段选遍（comping）：把一段区间指定给某一条 take。
//!
//! 区间存的是**绝对工程帧**，不跟着片段走；片段被删 / 切开 / 挪动时整组作废，
//! 免得工程里留下一堆指向旧位置的区间。没覆盖到的地方退回当前 take。
//! 展开成普通片段的动作放在这里，混音器与离线渲染因此不用认识「拼版」这个概念。

use serde::{Deserialize, Serialize};

use crate::project::{Clip, Track};
use crate::time::Frames;

use super::{COMP_FADE, Project};

/// 一段「用第几遍」的覆盖区间，`start..end` 是时间线绝对帧。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompSegment {
    pub start: Frames,
    pub end: Frames,
    pub take_id: u64,
}

/// 展开 comp 时需要的组信息。
struct Group<'a> {
    start: Frames,
    end: Frames,
    active: u64,
    takes: Vec<&'a Clip>,
}

impl Project {
    /// 这组 take 能不能拼。返回可直接展示给用户的中文原因。
    ///
    /// v1 只认「原始录音、无编辑、无变速、无淡化」的片段：展开子区间要改
    /// `start` / `offset` / `length`，带映射表或包络的片段没法这样安全裁剪。
    pub fn comp_error(&self, group: u64) -> Option<String> {
        let Some(info) = self.comp_group(group) else {
            return Some("take 组不存在".into());
        };
        if info.takes.len() < 2 {
            return Some("这组只有一遍，拼不了".into());
        }
        for clip in &info.takes {
            if clip.start != info.start || clip.end() != info.end {
                return Some("同组 take 的起止不一致，不能拼".into());
            }
            if clip.rate != 1.0
                || clip.pitch_semitones != 0.0
                || clip.has_edits()
                || clip.has_edit_window()
                || clip.fade_in > 0
                || clip.fade_out > 0
                || !clip.envelope.is_empty()
            {
                return Some("这条 take 有变速 / 编辑 / 淡化，先清掉再拼".into());
            }
        }
        None
    }

    pub fn can_comp(&self, group: u64) -> bool {
        self.comp_error(group).is_none()
    }

    pub fn has_comp(&self, group: u64) -> bool {
        self.comps
            .get(&group)
            .is_some_and(|segments| !segments.is_empty())
    }

    /// 某一帧归哪条 take；`None` 表示没被覆盖，退回当前 take。
    pub fn comp_take_at(&self, group: u64, frame: Frames) -> Option<u64> {
        self.comps
            .get(&group)?
            .iter()
            .find(|seg| seg.start <= frame && frame < seg.end)
            .map(|seg| seg.take_id)
    }

    /// 把 `[start, end)` 指定给 `take_id`，已有覆盖里重叠的部分被顶掉。
    pub fn set_comp_segment(
        &mut self,
        group: u64,
        start: Frames,
        end: Frames,
        take_id: u64,
    ) -> Result<(), String> {
        if let Some(reason) = self.comp_error(group) {
            return Err(reason);
        }
        let info = self.comp_group(group).ok_or("take 组不存在")?;
        if !info.takes.iter().any(|clip| clip.id == take_id) {
            return Err("选中的片段不在这个 take 组里".into());
        }
        let start = start.clamp(info.start, info.end);
        let end = end.clamp(info.start, info.end);
        if start >= end {
            return Err("选区不在这组 take 的范围内".into());
        }

        let mut kept = Vec::new();
        if let Some(existing) = self.comps.get(&group) {
            for seg in existing {
                if seg.end <= start || seg.start >= end {
                    kept.push(seg.clone());
                    continue;
                }
                if seg.start < start {
                    kept.push(CompSegment {
                        start: seg.start,
                        end: start,
                        take_id: seg.take_id,
                    });
                }
                if seg.end > end {
                    kept.push(CompSegment {
                        start: end,
                        end: seg.end,
                        take_id: seg.take_id,
                    });
                }
            }
        }
        kept.push(CompSegment {
            start,
            end,
            take_id,
        });
        kept.sort_by_key(|seg| seg.start);

        // 同一条 take 的相邻区间合并，少开几个解码器。
        let mut merged: Vec<CompSegment> = Vec::with_capacity(kept.len());
        for seg in kept {
            if let Some(last) = merged.last_mut()
                && last.take_id == seg.take_id
                && last.end == seg.start
            {
                last.end = seg.end;
            } else {
                merged.push(seg);
            }
        }
        self.comps.insert(group, merged);
        Ok(())
    }

    /// 清掉整组拼版，退回「当前 take 整段播放」。
    pub fn clear_comp(&mut self, group: u64) -> bool {
        self.comps.remove(&group).is_some()
    }

    /// 存盘前丢掉悬空引用：片段 / 轨被删之后，区间不该让下次加载直接失败。
    pub fn prune_comps(&mut self) {
        let groups: Vec<u64> = self.comps.keys().copied().collect();
        for group in groups {
            // 先把组信息拷成标量 / 自有 id 列表：借着 `self.tracks` 的引用时
            // 不能再对 `self.comps` 下手，借用检查器不让人这么干。
            let Some((start, end, take_ids)) = self.comp_group(group).map(|info| {
                (
                    info.start,
                    info.end,
                    info.takes.iter().map(|clip| clip.id).collect::<Vec<_>>(),
                )
            }) else {
                self.comps.remove(&group);
                continue;
            };
            if take_ids.len() < 2 {
                self.comps.remove(&group);
                continue;
            }
            if let Some(segments) = self.comps.get_mut(&group) {
                segments.retain(|seg| {
                    seg.start < seg.end
                        && seg.start >= start
                        && seg.end <= end
                        && take_ids.contains(&seg.take_id)
                });
                segments.sort_by_key(|seg| seg.start);
            }
            if self
                .comps
                .get(&group)
                .is_some_and(|segments| segments.is_empty())
            {
                self.comps.remove(&group);
            }
        }
    }

    /// 混音 / 导出真正看到的片段：comp 区间在这里展开成普通片段。
    ///
    /// 界面仍用 `Track::audible_clips()` 画一条整段，所以时间线上不会出现一堆
    /// 拼出来的小方块；只有声音按选遍走。
    pub fn audible_clips(&self, track: &Track) -> Vec<Clip> {
        let mut out = Vec::new();
        let mut expanded = Vec::new();
        for clip in &track.clips {
            if clip.length == 0 {
                continue;
            }
            let Some(group) = clip.take_group else {
                if clip.plays() {
                    out.push(clip.clone());
                }
                continue;
            };
            if !self.comps.contains_key(&group) {
                if clip.plays() {
                    out.push(clip.clone());
                }
                continue;
            }
            if expanded.contains(&group) {
                continue;
            }
            expanded.push(group);
            out.extend(self.expand_comp(group));
        }
        out
    }

    fn expand_comp(&self, group: u64) -> Vec<Clip> {
        let Some(info) = self.comp_group(group) else {
            return Vec::new();
        };
        if self.comp_error(group).is_some() {
            // 运行期不静默改数据：拼不了就整段退回当前 take，和没拼一样。
            return info
                .takes
                .iter()
                .find(|clip| clip.id == info.active)
                .map(|clip| (*clip).clone())
                .into_iter()
                .collect();
        }

        let mut pieces: Vec<(Frames, Frames, u64)> = Vec::new();
        let mut cursor = info.start;
        if let Some(segments) = self.comps.get(&group) {
            for seg in segments {
                if seg.start >= info.end || seg.end <= info.start {
                    continue;
                }
                let start = seg.start.max(info.start);
                let end = seg.end.min(info.end);
                if start >= end || !info.takes.iter().any(|clip| clip.id == seg.take_id) {
                    continue;
                }
                if start > cursor {
                    pieces.push((cursor, start, info.active));
                }
                pieces.push((start, end, seg.take_id));
                cursor = end.max(cursor);
            }
        }
        if cursor < info.end {
            pieces.push((cursor, info.end, info.active));
        }

        let mut merged: Vec<(Frames, Frames, u64)> = Vec::new();
        for piece in pieces {
            if let Some(last) = merged.last_mut()
                && last.2 == piece.2
                && last.1 == piece.0
            {
                last.1 = piece.1;
            } else {
                merged.push(piece);
            }
        }

        let mut clips: Vec<Clip> = merged
            .into_iter()
            .enumerate()
            .map(|(index, (start, end, take_id))| {
                let source = info
                    .takes
                    .iter()
                    .find(|clip| clip.id == take_id)
                    .copied()
                    .unwrap_or_else(|| {
                        info.takes
                            .iter()
                            .find(|clip| clip.id == info.active)
                            .expect("active take 还在")
                    });
                let mut clip = source.clone();
                clip.id = comp_clip_id(group, index);
                clip.start = start;
                clip.length = end - start;
                // 没有编辑 / 变速，`rate` 恒为 1，素材偏移按时间线差直接加。
                clip.offset = source.offset + start.saturating_sub(source.start);
                clip.take_group = None;
                clip.take_active = true;
                clip.fade_in = 0;
                clip.fade_out = 0;
                clip.envelope.clear();
                clip.edits.clear();
                clip.edit_window = None;
                clip.source_length = 0;
                clip.rate = 1.0;
                clip.pitch_semitones = 0.0;
                clip
            })
            .collect();

        // 接缝处做等功率交叉淡化：把后一段往前多拉 `fade` 帧，前一段自己不缩短——
        // 它照旧播到原终点，只是在尾巴上淡出。淡化长度由几何决定，不另存字段：
        // `Track::overlaps_of` 算出来就是它，混音器那边的自动交叉淡化直接接手。
        for index in 1..clips.len() {
            let (left, right) = clips.split_at_mut(index);
            let before = &left[index - 1];
            let after = &mut right[0];
            let fade = comp_fade(before, after, info.start);
            if fade == 0 {
                continue;
            }
            after.start -= fade;
            after.offset -= fade;
            after.length += fade;
        }
        clips
    }

    fn comp_group(&self, group: u64) -> Option<Group<'_>> {
        let takes: Vec<&Clip> = self
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .filter(|clip| clip.take_group == Some(group) && clip.length > 0)
            .collect();
        if takes.is_empty() {
            return None;
        }
        let start = takes.iter().map(|clip| clip.start).min()?;
        let end = takes.iter().map(|clip| clip.end()).max()?;
        let active = takes
            .iter()
            .find(|clip| clip.take_active)
            .map(|clip| clip.id)
            .unwrap_or(takes[0].id);
        Some(Group {
            start,
            end,
            active,
            takes,
        })
    }
}

/// 一段接缝能用多长的交叉淡化。
///
/// 上限依次是：固定长度、两侧各自长度的一半（短段不能被两头各一次淡入淡出吃光，
/// 否则那一小截从头到尾都在斜坡上）、后一段手上还有多少素材（`offset`，没有
/// 预卷就没法往前拉）、以及整组开头（不越过 take 的起点）。
fn comp_fade(before: &Clip, after: &Clip, group_start: Frames) -> Frames {
    COMP_FADE
        .min(before.length / 2)
        .min(after.offset)
        .min(after.length / 2)
        .min(after.start.saturating_sub(group_start))
}

/// 展开出来的片段用高位 id：不和工程里的小 id 撞，也让界面能一眼认出
/// 「这不是工程里真实存在的片段」。
///
/// 交叉淡化照旧按 id 配对：混音器算重叠时用的是 `Project::audible_clips()` 展开后
/// 的那份片段（`Track::overlaps_of`），展开段彼此之间因此也能查到。
fn comp_clip_id(group: u64, index: usize) -> u64 {
    const FLAG: u64 = 1 << 63;
    FLAG | ((group & 0x7fff_ffff) << 20) | (index as u64 & 0xf_ffff)
}
