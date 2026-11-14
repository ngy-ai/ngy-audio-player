//! 主总线：所有轨道汇总之后、送输出之前的那一段。
//!
//! 顺序固定：**主插入链 → 主推子 → 软限幅**。限幅放最后是因为它要挡的是
//! 主推子之后真正送出去的信号；先限幅再推增益，拉高推子就会重新越界。

use std::sync::Arc;

use ngy_audio_engine::dsp::PeakMeter;

use crate::project::{MasterBus, fader_factor};

use super::effect::SlotStream;

pub(super) struct MasterStream {
    pub(super) slots: Vec<SlotStream>,
    pub(super) gain_db: f32,
    /// 曲线接管时的推子值。`None` 用手动值，与轨道推子同一套语义。
    pub(super) auto_gain_db: Option<f32>,
    pub(super) soft_limit: bool,
    /// 主总线表。量的是真正送出去的那一块：主推子与限幅之后。
    pub(super) meter: Arc<PeakMeter>,
    /// 增益过渡还剩多少帧。只在「自动化接管 / 放开」时置位：那两处系数
    /// 整段跳变，直接跳就是一声咔哒。
    ramp_left: usize,
    ramp_total: usize,
    ramp_from: f32,
    rate: u32,
}

impl MasterStream {
    pub(super) fn new(master: &MasterBus, rate: u32) -> Self {
        Self {
            slots: master
                .effects
                .iter()
                .map(|slot| SlotStream::new(slot, rate))
                .collect(),
            gain_db: master.gain_db,
            auto_gain_db: None,
            soft_limit: master.soft_limit,
            meter: Arc::new(PeakMeter::new()),
            ramp_left: 0,
            // 和轨道推子一样 5 ms：短到听不出渐变，长到能抹平一次跳变。
            ramp_total: (rate as usize / 200).max(1),
            ramp_from: 1.0,
            rate,
        }
    }

    /// 这一块实际生效的线性增益。曲线值优先，推到底就是 0。
    pub(super) fn gain(&self) -> f32 {
        fader_factor(self.auto_gain_db.unwrap_or(self.gain_db))
    }

    /// 从 `from`（跳变前生效的线性增益）走到当前增益，用掉 `ramp_total` 帧。
    pub(super) fn start_gain_ramp(&mut self, from: f32) {
        if (from - self.gain()).abs() < 1e-6 {
            self.ramp_left = 0;
            return;
        }
        self.ramp_from = from;
        self.ramp_left = self.ramp_total;
    }

    /// 主总线没有解码器，结构变化就地重建即可，不用让上层重建整个混音器。
    pub(super) fn update_from(&mut self, master: &MasterBus) {
        self.gain_db = master.gain_db;
        self.soft_limit = master.soft_limit;

        let mut reusable = self.slots.len() == master.effects.len();
        if reusable {
            for (stream, slot) in self.slots.iter_mut().zip(&master.effects) {
                if !stream.update_from(slot) {
                    reusable = false;
                    break;
                }
            }
        }
        if !reusable {
            self.slots = master
                .effects
                .iter()
                .map(|slot| SlotStream::new(slot, self.rate))
                .collect();
        }
    }

    /// 处理一整块（`out` 是 2 声道交错样本），末尾按软限幅开关收尾。
    pub(super) fn process(&mut self, out: &mut [f32]) {
        // 全旁通时连逐帧循环都不进，输出与「没接主链」逐位一致。
        if self.slots.iter().any(|slot| slot.active_enabled()) {
            // 和轨道缓冲一样：槽在外层、帧在内层，插件槽按整块处理，
            // 链上先后顺序保持不变。
            for slot in &mut self.slots {
                slot.prepare();
                if slot.is_plugin() {
                    if slot.active_enabled() {
                        slot.process_block(out);
                    }
                    continue;
                }
                for frame in out.chunks_exact_mut(2) {
                    // 主总线的槽不接侧链：源轨道在总线里已经混在一起了。
                    let (left, right) = slot.process(frame[0], frame[1], None);
                    frame[0] = left;
                    frame[1] = right;
                }
            }
        }

        let gain = self.gain();
        if self.ramp_left > 0 {
            self.apply_gain_ramp(out, gain);
        } else if gain == 0.0 {
            out.fill(0.0);
        } else if gain != 1.0 {
            for sample in out.iter_mut() {
                *sample *= gain;
            }
        }

        if self.soft_limit {
            for sample in out.iter_mut() {
                *sample = soft_limit(*sample);
            }
        }

        // 表量在最后：用户要看见的是「耳朵听到的那一块」有多大。
        self.meter.observe_block(out);
    }

    /// 过渡块：从 `ramp_from` 线性走到 `to`，跨块接着走。
    fn apply_gain_ramp(&mut self, out: &mut [f32], to: f32) {
        let total = self.ramp_total.max(1) as f32;
        let from = self.ramp_from;
        let mut left = self.ramp_left;
        for frame in out.chunks_exact_mut(2) {
            if left == 0 {
                frame[0] *= to;
                frame[1] *= to;
                continue;
            }
            let t = 1.0 - left as f32 / total;
            let gain = from + (to - from) * t;
            left -= 1;
            frame[0] *= gain;
            frame[1] *= gain;
        }
        self.ramp_left = left;
    }
}

/// 软限幅：0.9 以下原样，以上平滑压到 1.0。
///
/// 和 `decode::to_stereo` 里的下混限幅是同一套思路，但那边是私有实现，
/// 这里不为了复用十行代码去动播放路径。硬削顶会塞进大量奇次谐波，
/// 听感是刺耳的「炸」，所以上限用 `tanh` 平滑收。
pub(super) fn soft_limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let magnitude = sample.abs();
    if magnitude <= KNEE {
        return sample;
    }
    let over = (magnitude - KNEE) / (1.0 - KNEE);
    sample.signum() * (KNEE + (1.0 - KNEE) * over.tanh())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::EffectKind;

    fn master_with(slots: &[EffectKind]) -> MasterBus {
        let mut master = MasterBus::default();
        for (index, kind) in slots.iter().enumerate() {
            master.effects.push(crate::project::EffectSlot::new(
                index as u64 + 1,
                kind.clone(),
            ));
        }
        master
    }

    #[test]
    fn silent_master_fader_zeroes_the_block() {
        let mut master = MasterStream::new(&master_with(&[]), 48_000);
        master.gain_db = -60.0;
        let mut out = vec![0.5, -0.5, 0.25, -0.25];
        master.process(&mut out);
        assert!(out.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn bypassed_master_chain_is_bit_exact() {
        let mut plain = MasterStream::new(&master_with(&[]), 48_000);
        let mut bypassed = MasterStream::new(&master_with(&[EffectKind::Eq]), 48_000);
        bypassed.slots[0].enabled = false;

        let input = vec![0.1, -0.2, 0.3, -0.4];
        let mut expected = input.clone();
        plain.process(&mut expected);
        let mut actual = input;
        bypassed.process(&mut actual);
        assert_eq!(actual, expected);
    }

    #[test]
    fn soft_limit_keeps_signals_in_range() {
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
        assert!(soft_limit(4.0) <= 1.0);
        assert!(soft_limit(-4.0) >= -1.0);
        assert!(soft_limit(0.95) > 0.9);
    }
}
