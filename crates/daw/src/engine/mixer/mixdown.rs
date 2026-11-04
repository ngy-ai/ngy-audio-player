//! 块级总控：推进游标、判断能否就地更新、按路由把各轨汇总输出。
//!
//! 处理顺序是固定的，后续加功能只能往里插，不能调换：
//!
//! `片段解码 → 片段增益 → 淡入淡出 / 交叉淡化 → 轨道插入链 → 推子
//!  → 总线汇总（父总线的插入链 → 它自己的推子）→ 主总线`
//!
//! 总线按拓扑序求值：子轨先算完并汇入父总线的缓冲，父总线才跑自己的链与
//! 推子，因此同一条总线一块只处理一次，不是每条子轨各处理一次。

use std::sync::Arc;

use crate::engine::params::{MASTER_OWNER, ParamKind, ParamSnapshot};
use crate::project::{Clip, Project};
use crate::time::Frames;

use super::master::MasterStream;
use super::track::TrackStream;

pub(crate) struct Mixer {
    pub(super) tracks: Vec<TrackStream>,
    /// 所有轨道汇总之后过这里：主链 → 主推子 → 软限幅。
    master: MasterStream,
    /// 下一块要从工程的哪一帧开始。
    position: Frames,
    /// 连续量参数。结构变化不走这里。
    params: Arc<ParamSnapshot>,
    /// 上次同步过的参数版本；`None` 表示还没同步过。
    params_version: Option<u64>,
    /// 每条轨这一块该不该出声（静音、独奏、总线传播都算在这里）。
    audible: Vec<bool>,
    /// 求值顺序：子轨在前，父总线在后。
    order: Vec<usize>,
    /// 每条轨的下游下标，`None` 是主总线。
    destinations: Vec<Option<usize>>,
}

impl Mixer {
    /// 从 `from` 帧开始混。游标会直接对齐到该位置，不做「从头读再丢掉」。
    pub(crate) fn new(project: &Project, from: Frames, params: Arc<ParamSnapshot>) -> Self {
        #[cfg(test)]
        BUILD_COUNT.with(|count| count.set(count.get() + 1));

        let audible = project.audible();
        let (order, destinations) = build_routing(project);
        Self {
            tracks: project
                .tracks
                .iter()
                .enumerate()
                .map(|(index, track)| {
                    TrackStream::new(track, audible[index], project.sample_rate, from)
                })
                .collect(),
            master: MasterStream::new(&project.master, project.sample_rate),
            position: from,
            params,
            params_version: None,
            audible,
            order,
            destinations,
        }
    }

    pub(crate) fn position(&self) -> Frames {
        self.position
    }

    /// 结构没变时只更新参数，别重开解码器。
    ///
    /// 拖增益 / 声像滑块会连续发很多次 `SetProject`，每次都重建全部解码器的话
    /// 声音会一顿一顿。这里检查「轨道身份、路由、片段身份与位置」，
    /// 都没变就只改系数；只要有一项变了就返回 `false`，让调用方整份重建。
    pub(crate) fn update_from(&mut self, project: &Project) -> bool {
        if project.tracks.len() != self.tracks.len() {
            return false;
        }
        let audible = project.audible();

        for (index, (stream, track)) in self.tracks.iter_mut().zip(&project.tracks).enumerate() {
            // 轨道身份、类型、路由决定缓冲往哪汇，变一个都得重排拓扑序。
            if stream.id != track.id || stream.kind != track.kind || stream.output != track.output {
                return false;
            }
            let clips: Vec<&Clip> = track.clips.iter().filter(|clip| clip.length > 0).collect();
            if stream.clips.len() != clips.len() {
                return false;
            }

            for (current, next) in stream.clips.iter_mut().zip(clips) {
                // 位置、素材偏移、长度决定了解码游标在哪，变一个就得重建。
                if current.clip.id != next.id
                    || current.clip.start != next.start
                    || current.clip.offset != next.offset
                    || current.clip.length != next.length
                {
                    return false;
                }
                // 淡入淡出和片段增益是纯系数，就地更新。
                current.clip.fade_in = next.fade_in;
                current.clip.fade_out = next.fade_out;
                current.clip_gain = next.gain_factor();
            }

            // 插入链：加槽、删槽、换效果类型会改变 Chain 的语义，得重建；
            // 只是改参数或旁通开关，就地更新就够。
            if stream.slots.len() != track.effects.len() {
                return false;
            }
            for (slot_stream, slot) in stream.slots.iter_mut().zip(&track.effects) {
                if !slot_stream.update_from(slot) {
                    return false;
                }
            }

            // 推子 / 声像 / 静音 / 独奏同理：改的是系数，不是解码游标。
            stream.gain_db = track.gain_db;
            stream.pan = track.pan;
            stream.refresh_gains(audible[index]);
        }

        self.audible = audible;
        // 主总线没有解码器，怎么改都是就地更新，不会让混音器重建。
        self.master.update_from(&project.master);

        true
    }

    /// 混一块到 `out`（会被清空并填成 `frames * 2` 个样本）。
    pub(crate) fn mix(&mut self, out: &mut Vec<f32>, frames: usize) -> anyhow::Result<()> {
        // 每块最多读一次快照；版本没变就一个原子量都不多读。
        self.sync_params();

        out.clear();
        out.resize(frames * 2, 0.0);

        // 缓冲必须先整体归零，再让子轨往里汇：总线轨的缓冲是累加器。
        for track in &mut self.tracks {
            if !track.is_silent() {
                track.clear(frames);
            }
        }

        let block_start = self.position;
        for step in 0..self.order.len() {
            let index = self.order[step];
            let destination = self.destinations[index];
            let track = &mut self.tracks[index];
            // 静音轨连解码都省了：独奏别的轨时这里最省。
            if track.is_silent() {
                continue;
            }
            if track.is_audio() {
                track.render_clips(block_start, frames)?;
            }
            track.run_slots();
            track.apply_fader();

            match destination {
                Some(target) => self.accumulate(index, target),
                None => {
                    let buffer = &self.tracks[index].buffer;
                    for (sample, value) in out.iter_mut().zip(buffer.iter()) {
                        *sample += value;
                    }
                }
            }
        }

        // 汇总之后才进主总线：主链 → 主推子 → 软限幅。
        self.master.process(out);

        self.position = block_start.saturating_add(frames as u64);
        Ok(())
    }

    /// 把 `from` 的缓冲加到 `to` 的缓冲上（父总线累加子轨）。
    fn accumulate(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let (source, destination) = if from < to {
            let (head, tail) = self.tracks.split_at_mut(to);
            (&head[from].buffer, &mut tail[0].buffer)
        } else {
            let (head, tail) = self.tracks.split_at_mut(from);
            (&tail[0].buffer, &mut head[to].buffer)
        };
        for (target, value) in destination.iter_mut().zip(source.iter()) {
            *target += value;
        }
    }

    /// 把参数快照里的连续量搬到轨道与效果槽上。版本没变就跳过。
    ///
    /// 只扫一遍快照：逐个参数查表是「参数数 × 槽数」次，扫描是「槽数 ×
    /// 轨道数」次，后者在 20 轨 × 3 效果这种规模下便宜得多。
    fn sync_params(&mut self) {
        let version = self.params.version();
        if self.params_version == Some(version) {
            return;
        }
        self.params_version = Some(version);

        {
            // 拆分借用：闭包只碰轨道、主总线与快照，不动 self 的其它字段。
            let (tracks, master, params) = (&mut self.tracks, &mut self.master, &self.params);
            params.for_each(|key, value| {
                if key.owner == MASTER_OWNER {
                    match key.kind {
                        ParamKind::Gain => master.gain_db = value,
                        ParamKind::Effect(index) => {
                            if let Some(slot) =
                                master.slots.iter_mut().find(|slot| slot.id == key.slot)
                            {
                                slot.set_param(index, value);
                            }
                        }
                        ParamKind::Pan => {}
                    }
                    return;
                }

                let Some(track) = tracks.iter_mut().find(|track| track.id == key.owner) else {
                    return;
                };
                match key.kind {
                    ParamKind::Gain => track.gain_db = value,
                    ParamKind::Pan => track.pan = value,
                    ParamKind::Effect(index) => {
                        if let Some(slot) = track.slots.iter_mut().find(|slot| slot.id == key.slot)
                        {
                            slot.set_param(index, value);
                        }
                    }
                }
            });
        }

        for (track, audible) in self.tracks.iter_mut().zip(&self.audible) {
            track.refresh_gains(*audible);
        }
    }
}

/// 算拓扑序与下游表。
///
/// 加载时已经校验过无环；这里仍留一条兜底：真拿到环就把剩下的轨按原顺序
/// 追加，宁可路由不准，也不要漏掉一条轨或者卡住混音线程。
fn build_routing(project: &Project) -> (Vec<usize>, Vec<Option<usize>>) {
    let count = project.tracks.len();
    let destinations: Vec<Option<usize>> = project
        .tracks
        .iter()
        .map(|track| {
            track
                .output
                .and_then(|id| project.tracks.iter().position(|item| item.id == id))
        })
        .collect();

    // 入度 = 有多少条子轨把信号送到我这里。
    let mut indegree = vec![0usize; count];
    for destination in destinations.iter().flatten() {
        indegree[*destination] += 1;
    }

    let mut queue: std::collections::VecDeque<usize> =
        (0..count).filter(|index| indegree[*index] == 0).collect();
    let mut order = Vec::with_capacity(count);
    while let Some(node) = queue.pop_front() {
        order.push(node);
        if let Some(destination) = destinations[node] {
            indegree[destination] = indegree[destination].saturating_sub(1);
            if indegree[destination] == 0 {
                queue.push_back(destination);
            }
        }
    }

    if order.len() < count {
        for index in 0..count {
            if !order.contains(&index) {
                order.push(index);
            }
        }
    }

    (order, destinations)
}

#[cfg(test)]
thread_local! {
    /// 测试用的重建计数。按线程计，并行跑的用例互不干扰。
    static BUILD_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// 这个线程上 `Mixer::new` 被调了多少次，验证「改参数不重建混音器」。
#[cfg(test)]
pub(super) fn build_count() -> u64 {
    BUILD_COUNT.with(std::cell::Cell::get)
}
