//! 一条轨：先把本轨片段混进自己的缓冲，再由块级总控按推子系数汇总。
//!
//! 轨道缓冲的存在是为了让「每轨处理」和「汇总」分开：插入链、发送、表都要
//! 用到推子之前的整块信号，直接往主输出上累加就没法回头处理了。

use crate::engine::BLOCK_FRAMES;
use crate::project::{Track, balance_gains, db_to_factor};
use crate::time::Frames;

use super::clip::ClipStream;
use super::effect::SlotStream;

pub(super) struct TrackStream {
    pub(super) id: u64,
    pub(super) clips: Vec<ClipStream>,
    /// 插入链。顺序就是处理顺序，与工程里的 `effects` 一一对应。
    pub(super) slots: Vec<SlotStream>,
    /// 推子与声像的原始值，参数快照改的就是这两个。
    pub(super) gain_db: f32,
    pub(super) pan: f32,
    /// 可听性由工程决定（结构变化），参数通道不碰。
    pub(super) mute: bool,
    pub(super) solo: bool,
    /// 已经乘上轨道增益与声像平衡的左右系数（推子）。
    pub(super) left_gain: f32,
    pub(super) right_gain: f32,
    /// 本轨这一块的样本，推子之前。`new` 时一次分配够一块，之后只清空重填。
    pub(super) buffer: Vec<f32>,
}

impl TrackStream {
    pub(super) fn new(track: &Track, any_solo: bool, project_rate: u32, from: Frames) -> Self {
        // 同轨相邻片段重叠的地方做自动交叉淡化，不写进工程数据：
        // 拖动片段时重叠随位置变化，存下来反而会和用户手设的淡化打架。
        let overlaps = track.overlaps();
        let mut stream = Self {
            id: track.id,
            clips: track
                .clips
                .iter()
                .filter(|clip| clip.length > 0)
                .map(|clip| {
                    let cross_in = overlaps
                        .iter()
                        .find(|overlap| overlap.after == clip.id)
                        .map(|overlap| overlap.length)
                        .unwrap_or(0);
                    let cross_out = overlaps
                        .iter()
                        .find(|overlap| overlap.before == clip.id)
                        .map(|overlap| overlap.length)
                        .unwrap_or(0);
                    ClipStream::new(clip, project_rate, from, cross_in, cross_out)
                })
                .collect(),
            slots: track
                .effects
                .iter()
                .map(|slot| SlotStream::new(slot, project_rate))
                .collect(),
            gain_db: track.gain_db,
            pan: track.pan,
            mute: track.mute,
            solo: track.solo,
            left_gain: 0.0,
            right_gain: 0.0,
            // 按整块预留：`mix` 里只 resize 到这个长度，不再向系统要内存。
            buffer: Vec::with_capacity(BLOCK_FRAMES * 2),
        };
        stream.refresh_gains(any_solo);
        stream
    }

    /// 重算推子系数。结构变化与参数变化都走这里，只有这一处算 dB → 线性。
    pub(super) fn refresh_gains(&mut self, any_solo: bool) {
        let audible = !self.mute && (!any_solo || self.solo);
        if !audible {
            self.left_gain = 0.0;
            self.right_gain = 0.0;
            return;
        }
        let gain = db_to_factor(self.gain_db);
        let (left, right) = balance_gains(self.pan);
        self.left_gain = gain * left;
        self.right_gain = gain * right;
    }

    /// 静音 / 未被独奏选中：这一轨既不解码也不进汇总。
    pub(super) fn is_silent(&self) -> bool {
        self.left_gain == 0.0 && self.right_gain == 0.0
    }

    /// 把本轨这一块的样本填进 `buffer`。
    ///
    /// 顺序：片段解码 → 片段增益 → 淡化 / 交叉淡化 → 插入链。推子与发送
    /// 在 `sum_into` 之后的世界里，不在缓冲里。
    pub(super) fn render(&mut self, block_start: Frames, frames: usize) -> anyhow::Result<()> {
        self.buffer.clear();
        self.buffer.resize(frames * 2, 0.0);
        for clip in &mut self.clips {
            clip.mix_into(&mut self.buffer, block_start, frames)?;
        }
        self.run_slots();
        Ok(())
    }

    /// 跑插入链。
    ///
    /// 全部旁通时连逐帧循环都不进：既省 CPU，也保证「全旁通」的输出与
    /// 压根没挂效果时逐位一致（不因为多绕一圈浮点而变形）。
    fn run_slots(&mut self) {
        if !self.slots.iter().any(|slot| slot.enabled) {
            return;
        }
        for slot in &mut self.slots {
            slot.prepare();
        }
        for frame in self.buffer.chunks_exact_mut(2) {
            let (mut left, mut right) = (frame[0], frame[1]);
            for slot in &mut self.slots {
                let (next_left, next_right) = slot.process(left, right);
                left = next_left;
                right = next_right;
            }
            frame[0] = left;
            frame[1] = right;
        }
    }

    /// 把轨道缓冲按推子系数叠加到主输出。
    pub(super) fn sum_into(&self, out: &mut [f32]) {
        for (pair, samples) in out.chunks_exact_mut(2).zip(self.buffer.chunks_exact(2)) {
            pair[0] += samples[0] * self.left_gain;
            pair[1] += samples[1] * self.right_gain;
        }
    }
}
