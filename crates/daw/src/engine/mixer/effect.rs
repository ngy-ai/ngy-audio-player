//! 一个效果槽的运行时实例。
//!
//! 每个槽自己持有一个 [`Chain`]：状态（滤波器记忆、压缩包络）互不共享，
//! 参数也各用各的。效果只跑在混音线程，绝不进 cpal 输出回调。
//!
//! 参数有两层：工程里的 `EffectParams` 是存盘值，参数快照是拖动中的临时值。
//! 两者都落到同一份 `EffectParams` 上，改完只把 `dirty` 标上，下一块开头
//! 再重算一次滤波器系数——不在逐样本的循环里做。

use ngy_audio_engine::dsp::{Chain, CompressorSettings, FxSettings, GateSettings};

use crate::engine::params::effect_param;
use crate::project::{EffectKind, EffectParams, EffectSlot, db_to_factor};

pub(super) struct SlotStream {
    pub(super) id: u64,
    pub(super) kind: EffectKind,
    /// 旁通。关掉时完全直通，一个滤波都不跑。
    pub(super) enabled: bool,
    params: EffectParams,
    chain: Chain,
    /// `EffectKind::Gain` 用的线性系数，避免逐帧 `powf`。
    gain: f32,
    /// 侧链检测源在本混音器里的轨道下标。`None` 表示用自己检测。
    sidechain: Option<usize>,
    /// 槽自报的处理延迟。补偿线的长度按它算，变了只能重建。
    latency_frames: u32,
    /// 参数改过、还没套进 `chain`。
    dirty: bool,
}

impl SlotStream {
    pub(super) fn new(slot: &EffectSlot, rate: u32) -> Self {
        let mut stream = Self {
            id: slot.id,
            kind: slot.kind,
            enabled: slot.enabled,
            params: slot.params,
            chain: Chain::new(rate),
            gain: 1.0,
            sidechain: None,
            latency_frames: slot.latency_frames,
            dirty: true,
        };
        stream.apply();
        stream
    }

    /// 结构没变时同步一份工程值。返回 `false` 表示槽的身份变了，必须重建。
    ///
    /// 自报延迟也算结构：它决定补偿线有多长，就地改会让两条路径错位。
    pub(super) fn update_from(&mut self, slot: &EffectSlot) -> bool {
        if self.id != slot.id || self.kind != slot.kind {
            return false;
        }
        if self.latency_frames != slot.latency_frames {
            return false;
        }
        self.enabled = slot.enabled;
        if self.params != slot.params {
            self.params = slot.params;
            self.dirty = true;
        }
        true
    }

    /// 每块开头调一次：参数变过就重算系数。
    pub(super) fn prepare(&mut self) {
        if self.dirty {
            self.apply();
        }
    }

    /// 指定侧链检测源（轨道下标）。`None` 恢复成自己检测。
    pub(super) fn set_sidechain(&mut self, target: Option<usize>) {
        self.sidechain = target;
    }

    pub(super) fn sidechain(&self) -> Option<usize> {
        self.sidechain
    }

    /// 旁通时完全直通，返回值与输入逐位相同。
    ///
    /// `detector` 是侧链源这一块的样本；槽没接侧链时忽略它，用自己检测。
    pub(super) fn process(
        &mut self,
        left: f32,
        right: f32,
        detector: Option<(f32, f32)>,
    ) -> (f32, f32) {
        if !self.enabled {
            return (left, right);
        }
        let sidechain = if self.sidechain.is_some() {
            detector
        } else {
            None
        };
        match self.kind {
            EffectKind::Gain => (left * self.gain, right * self.gain),
            // 每种效果只开自己那一段，其余参数保持默认（关），
            // 所以这里一条 Chain 换类型不用重建。
            _ => self.chain.process_with_detector(left, right, sidechain),
        }
    }

    /// 参数快照里的值。`index` 见 [`effect_param`]。
    pub(super) fn set_param(&mut self, index: u32, value: f32) {
        match index {
            effect_param::ENABLED => self.enabled = value >= 0.5,
            effect_param::THRESHOLD => self.params.threshold_db = value,
            effect_param::RATIO => self.params.ratio = value,
            effect_param::ATTACK => self.params.attack_ms = value,
            effect_param::RELEASE => self.params.release_ms = value,
            effect_param::MAKEUP => self.params.makeup_db = value,
            effect_param::LIMITER => self.params.limiter = value >= 0.5,
            effect_param::GATE_THRESHOLD => self.params.gate_threshold_db = value,
            effect_param::GATE_RANGE => self.params.gate_range_db = value,
            effect_param::GATE_ATTACK => self.params.gate_attack_ms = value,
            effect_param::GATE_RELEASE => self.params.gate_release_ms = value,
            effect_param::GAIN => self.params.gain_db = value,
            index if index >= effect_param::EQ_BAND_BASE => {
                let band = (index - effect_param::EQ_BAND_BASE) as usize;
                if let Some(gain) = self.params.eq.get_mut(band) {
                    *gain = value;
                } else {
                    return;
                }
            }
            _ => return,
        }
        self.dirty = true;
    }

    fn apply(&mut self) {
        self.dirty = false;
        self.gain = db_to_factor(self.params.gain_db);
        let settings = match self.kind {
            EffectKind::Eq => FxSettings {
                enabled: true,
                eq: self.params.eq,
                ..Default::default()
            },
            EffectKind::Compressor => FxSettings {
                enabled: true,
                compressor: CompressorSettings {
                    enabled: true,
                    threshold_db: self.params.threshold_db,
                    ratio: self.params.ratio,
                    attack_ms: self.params.attack_ms,
                    release_ms: self.params.release_ms,
                    makeup_db: self.params.makeup_db,
                    limiter: self.params.limiter,
                },
                ..Default::default()
            },
            EffectKind::Gate => FxSettings {
                enabled: true,
                gate: GateSettings {
                    enabled: true,
                    threshold_db: self.params.gate_threshold_db,
                    range_db: self.params.gate_range_db,
                    attack_ms: self.params.gate_attack_ms,
                    release_ms: self.params.gate_release_ms,
                },
                ..Default::default()
            },
            // 纯增益不经过 Chain，靠 `gain` 系数。
            EffectKind::Gain => FxSettings::default(),
        };
        self.chain.apply(&settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ngy_audio_engine::dsp::EQ_BANDS;

    fn slot_params() -> EffectParams {
        EffectParams::default()
    }

    fn slot(kind: EffectKind) -> EffectSlot {
        EffectSlot::new(1, kind)
    }

    #[test]
    fn bypassed_slots_return_the_input_unchanged() {
        let mut stream = SlotStream::new(&slot(EffectKind::Eq), 48_000);
        stream.enabled = false;
        for value in [0.0, 0.25, -0.75, 1.0] {
            assert_eq!(stream.process(value, -value, None), (value, -value));
        }
    }

    #[test]
    fn gain_slots_multiply_by_the_linear_factor() {
        let mut slot = slot(EffectKind::Gain);
        slot.params = slot_params();
        slot.params.gain_db = 6.0;
        let mut stream = SlotStream::new(&slot, 48_000);

        let (left, right) = stream.process(0.5, -0.5, None);
        let expected = 0.5 * db_to_factor(6.0);
        assert!((left - expected).abs() < 1e-6);
        assert!((right + expected).abs() < 1e-6);
    }

    #[test]
    fn identity_change_forces_a_rebuild() {
        let mut stream = SlotStream::new(&slot(EffectKind::Eq), 48_000);
        // 同一个槽改参数：就地更新。
        let mut next = slot(EffectKind::Eq);
        next.params.eq[0] = 3.0;
        assert!(stream.update_from(&next));
        assert!(stream.dirty);

        // 换成另一种效果：必须重建，Chain 的类型语义变了。
        let other = slot(EffectKind::Compressor);
        assert!(!stream.update_from(&other));
    }

    #[test]
    fn eq_band_parameters_address_by_offset() {
        let mut stream = SlotStream::new(&slot(EffectKind::Eq), 48_000);
        stream.set_param(effect_param::EQ_BAND_BASE + 5, 6.0);
        assert_eq!(stream.params.eq[5], 6.0);
        assert_eq!(stream.params.eq[4], 0.0);

        // 越界的段号要被忽略，不能 panic。
        stream.set_param(effect_param::EQ_BAND_BASE + EQ_BANDS as u32 + 3, 6.0);
    }
}
