//! 块级总控：推进游标、判断能否就地更新、把各轨样本汇总输出。
//!
//! 处理顺序是固定的，后续加功能只能往里插，不能调换：
//!
//! `片段解码 → 片段增益 → 淡入淡出 / 交叉淡化 → 轨道插入链 → 推子（增益 × 声像）
//!  → 发送 → 主总线`
//!
//! 本轮只到推子：插入链与发送、主总线在 M1 接进来。推子放在插入链之后，
//! 发送默认从推子之后取（post-fader），这样「拉下推子」= 这一轨在哪都听不到。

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
    /// 工程里是否有轨被独奏。结构变化时重算，参数同步时直接用。
    any_solo: bool,
}

impl Mixer {
    /// 从 `from` 帧开始混。游标会直接对齐到该位置，不做「从头读再丢掉」。
    pub(crate) fn new(project: &Project, from: Frames, params: Arc<ParamSnapshot>) -> Self {
        #[cfg(test)]
        BUILD_COUNT.with(|count| count.set(count.get() + 1));

        let any_solo = project.any_solo();
        Self {
            tracks: project
                .tracks
                .iter()
                .map(|track| TrackStream::new(track, any_solo, project.sample_rate, from))
                .collect(),
            master: MasterStream::new(&project.master, project.sample_rate),
            position: from,
            params,
            params_version: None,
            any_solo,
        }
    }

    pub(crate) fn position(&self) -> Frames {
        self.position
    }

    /// 结构没变时只更新参数，别重开解码器。
    ///
    /// 拖增益 / 声像滑块会连续发很多次 `SetProject`，每次都重建全部解码器的话
    /// 声音会一顿一顿。这里检查「轨道身份 + 片段身份、位置、长度」，
    /// 都没变就只改系数；只要有一项变了就返回 `false`，让调用方整份重建。
    pub(crate) fn update_from(&mut self, project: &Project) -> bool {
        if project.tracks.len() != self.tracks.len() {
            return false;
        }
        let any_solo = project.any_solo();
        self.any_solo = any_solo;

        for (stream, track) in self.tracks.iter_mut().zip(&project.tracks) {
            if stream.id != track.id {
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
            stream.mute = track.mute;
            stream.solo = track.solo;
            stream.refresh_gains(any_solo);
        }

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

        let block_start = self.position;
        for track in &mut self.tracks {
            // 静音轨连缓冲都不填：省下解码，也免得效果器在静音时继续积累包络。
            if track.is_silent() {
                continue;
            }
            track.render(block_start, frames)?;
            track.sum_into(out);
        }

        // 汇总之后才进主总线：主链 → 主推子 → 软限幅。
        // 多轨叠加很容易越过 0 dBFS，限幅在最后一段挡住。
        self.master.process(out);

        self.position = block_start.saturating_add(frames as u64);
        Ok(())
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
        let any_solo = self.any_solo;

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

        for track in &mut self.tracks {
            track.refresh_gains(any_solo);
        }
    }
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
