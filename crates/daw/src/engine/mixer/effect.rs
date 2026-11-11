//! 一个效果槽的运行时实例。
//!
//! 每个槽自己持有一个 [`Chain`]：状态（滤波器记忆、压缩包络）互不共享，
//! 参数也各用各的。效果只跑在混音线程，绝不进 cpal 输出回调。
//!
//! 参数有两层：工程里的 `EffectParams` 是存盘值，参数快照是拖动中的临时值。
//! 两者都落到同一份 `EffectParams` 上，改完只把 `dirty` 标上，下一块开头
//! 再重算一次滤波器系数——不在逐样本的循环里做。

use ngy_audio_engine::dsp::{Chain, CompressorSettings, FxSettings, GateSettings};

use crate::engine::BLOCK_FRAMES;
use crate::engine::params::effect_param;
use crate::plugin::PluginRunner;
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
    /// 自动化这一块给的覆盖值（参数编号, 值）。混音器每块开头清空重填。
    ///
    /// 覆盖值不写进 `params`：曲线被关掉 / 删掉之后参数要立刻回到手动值，
    /// 和推子 / 声像的 `auto_gain_db` 是同一套语义。
    auto: Vec<(u32, f32)>,
    /// 自动化覆盖的旁通开关。`None` 表示用槽自己的值。
    auto_enabled: Option<bool>,
    /// 插件实例。只在这个槽是 `EffectKind::Plugin` 时有值，且只活在混音线程。
    plugin: Option<PluginRunner>,
    /// 插件打不开 / 处理失败的原因。槽照旧直通，由界面报错，不打断混音。
    plugin_error: Option<String>,
}

impl SlotStream {
    pub(super) fn new(slot: &EffectSlot, rate: u32) -> Self {
        // 插件打不开是运行期的事（工程要能在没装插件的机器上打开）：记下原因，
        // 这个槽之后一直直通，界面再告诉用户缺的是哪一个。
        let (plugin, plugin_error) = match slot.kind.plugin() {
            None => (None, None),
            Some(reference) => {
                match PluginRunner::open_with_state(
                    &reference.path,
                    &reference.id,
                    rate,
                    BLOCK_FRAMES,
                    slot.plugin_state.as_deref(),
                ) {
                    Ok(runner) => (Some(runner), None),
                    Err(error) => (None, Some(error)),
                }
            }
        };
        let mut stream = Self {
            id: slot.id,
            kind: slot.kind.clone(),
            enabled: slot.enabled,
            params: slot.params,
            chain: Chain::new(rate),
            gain: 1.0,
            sidechain: None,
            latency_frames: slot.latency_frames,
            dirty: true,
            // 常见的自动化曲线不会超过几条，先留够容量，混音线程里不再扩容。
            auto: Vec::with_capacity(4),
            auto_enabled: None,
            plugin,
            plugin_error,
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
        if !self.active_enabled() {
            return (left, right);
        }
        let sidechain = if self.sidechain.is_some() {
            detector
        } else {
            None
        };
        match &self.kind {
            EffectKind::Gain => (left * self.gain, right * self.gain),
            // 插件槽的宿主还没接（M1-9 的下一步），现在如实直通：
            // 插件不在时假装处理过比直通更难查。
            EffectKind::Plugin(_) => (left, right),
            // 每种效果只开自己那一段，其余参数保持默认（关），
            // 所以这里一条 Chain 换类型不用重建。
            _ => self.chain.process_with_detector(left, right, sidechain),
        }
    }

    /// 插件槽按整块处理，内置效果按样本处理；链上两种可以混着排。
    pub(super) fn is_plugin(&self) -> bool {
        self.plugin.is_some() || self.kind.plugin().is_some()
    }

    /// 导出这个槽的状态块（槽 id → base64），供存盘时写回工程。
    ///
    /// 失败只记一条告警：插件状态存不下来不该让整个工程存不了，旧状态也不能
    /// 被抹成空——那会让用户下次打开时丢音色。
    pub(super) fn plugin_state(&mut self) -> Option<(u64, String)> {
        let result = self.plugin.as_mut().map(|runner| runner.save_state());
        match result {
            Some(Ok(Some(state))) => Some((self.id, state)),
            Some(Err(error)) => {
                self.plugin_error = Some(error);
                None
            }
            Some(Ok(None)) | None => None,
        }
    }

    /// 插件出错时返回中文原因。槽照旧直通，界面据此提示「缺哪一个」。
    pub(super) fn plugin_error(&self) -> Option<&str> {
        self.plugin_error.as_deref()
    }

    /// 测试专用：把已经建好的实例塞进槽里，绕开「磁盘上得有 .clap」这个前提。
    /// 这样混音器的整条链路也能用静态插件做逐样本断言。
    #[cfg(test)]
    pub(super) fn set_test_plugin(&mut self, runner: PluginRunner) {
        self.plugin = Some(runner);
        self.plugin_error = None;
    }

    /// 处理一整块交错立体声。没有实例（插件缺失 / 之前失败）时什么都不做。
    ///
    /// 失败只发生一次：把实例丢掉、记下原因，之后每块都直通，
    /// 免得一个坏插件每 10 ms 报一次错把日志和混音线程都拖住。
    pub(super) fn process_block(&mut self, out: &mut [f32]) {
        let result = match self.plugin.as_mut() {
            Some(runner) => runner.process_block(out),
            None => return,
        };
        if let Err(error) = result {
            self.plugin_error = Some(error);
            self.plugin = None;
        }
    }

    /// 参数快照里的值（手动值）。`index` 见 [`effect_param`]。
    ///
    /// 值没变就直接返回：自动化写入路径会每块都调一次，不能让系数每块重算。
    pub(super) fn set_param(&mut self, index: u32, value: f32) {
        let value = normalize_param(index, value);
        if self.param(index) == Some(value) {
            return;
        }
        if index == effect_param::ENABLED {
            self.enabled = value >= 0.5;
        } else if !write_param(&mut self.params, index, value) {
            return;
        }
        self.dirty = true;
    }

    /// 手动值（工程值或拖动中的快照值），不含自动化覆盖。录制时读它。
    pub(super) fn param(&self, index: u32) -> Option<f32> {
        match index {
            effect_param::ENABLED => Some(f32::from(u8::from(self.enabled))),
            _ => read_param(&self.params, index),
        }
    }

    /// 自动化这一块的值。不写进 `params`，清掉就回到手动值。
    pub(super) fn set_auto(&mut self, index: u32, value: f32) {
        if index == effect_param::ENABLED {
            let enabled = value >= 0.5;
            if self.auto_enabled != Some(enabled) {
                self.auto_enabled = Some(enabled);
                self.dirty = true;
            }
            return;
        }
        // 未知编号 / 旁通在这里没处放：认不出来就别每块都记一笔。
        let value = normalize_param(index, value);
        if read_param(&self.params, index).is_none() {
            return;
        }
        match self.auto.iter_mut().find(|(known, _)| *known == index) {
            Some(entry) => {
                if entry.1 != value {
                    entry.1 = value;
                    self.dirty = true;
                }
            }
            None => {
                self.auto.push((index, value));
                self.dirty = true;
            }
        }
    }

    /// 清掉上一块的自动化覆盖值。混音器每块开头调一次。
    pub(super) fn clear_auto(&mut self) {
        if self.auto.is_empty() && self.auto_enabled.is_none() {
            return;
        }
        self.auto.clear();
        self.auto_enabled = None;
        self.dirty = true;
    }

    /// 这一块到底要不要跑效果：自动化覆盖优先于槽自己的旁通开关。
    pub(super) fn active_enabled(&self) -> bool {
        self.auto_enabled.unwrap_or(self.enabled)
    }

    fn apply(&mut self) {
        self.dirty = false;
        // 自动化值叠在手动值上；没有覆盖时就是 `params` 本身。
        let mut params = self.params;
        for (index, value) in &self.auto {
            write_param(&mut params, *index, *value);
        }
        self.gain = db_to_factor(params.gain_db);
        let settings = match &self.kind {
            EffectKind::Eq => FxSettings {
                enabled: true,
                eq: params.eq,
                ..Default::default()
            },
            EffectKind::Compressor => FxSettings {
                enabled: true,
                compressor: CompressorSettings {
                    enabled: true,
                    threshold_db: params.threshold_db,
                    ratio: params.ratio,
                    attack_ms: params.attack_ms,
                    release_ms: params.release_ms,
                    makeup_db: params.makeup_db,
                    limiter: params.limiter,
                },
                ..Default::default()
            },
            EffectKind::Gate => FxSettings {
                enabled: true,
                gate: GateSettings {
                    enabled: true,
                    threshold_db: params.gate_threshold_db,
                    range_db: params.gate_range_db,
                    attack_ms: params.gate_attack_ms,
                    release_ms: params.gate_release_ms,
                },
                ..Default::default()
            },
            // 纯增益不经过 Chain，靠 `gain` 系数；插件槽同理，处理在宿主里。
            EffectKind::Gain | EffectKind::Plugin(_) => FxSettings::default(),
        };
        self.chain.apply(&settings);
    }
}

/// 布尔量在快照里也是 f32：曲线给 0.7 和 1.0 都算「开」，先归一化再比较，
/// 否则同一个「开」会每块都让系数重算一次。
fn normalize_param(index: u32, value: f32) -> f32 {
    match index {
        effect_param::ENABLED | effect_param::LIMITER => f32::from(u8::from(value >= 0.5)),
        _ => value,
    }
}

/// 从 `EffectParams` 读一个参数。旁通开关不在里面（见 `SlotStream::enabled`）。
fn read_param(params: &EffectParams, index: u32) -> Option<f32> {
    Some(match index {
        effect_param::LIMITER => f32::from(u8::from(params.limiter)),
        effect_param::THRESHOLD => params.threshold_db,
        effect_param::RATIO => params.ratio,
        effect_param::ATTACK => params.attack_ms,
        effect_param::RELEASE => params.release_ms,
        effect_param::MAKEUP => params.makeup_db,
        effect_param::GATE_THRESHOLD => params.gate_threshold_db,
        effect_param::GATE_RANGE => params.gate_range_db,
        effect_param::GATE_ATTACK => params.gate_attack_ms,
        effect_param::GATE_RELEASE => params.gate_release_ms,
        effect_param::GAIN => params.gain_db,
        index if index >= effect_param::EQ_BAND_BASE => *params
            .eq
            .get((index - effect_param::EQ_BAND_BASE) as usize)?,
        _ => return None,
    })
}

/// 写一个参数。旁通开关不在 `EffectParams` 上，交给调用方。
fn write_param(params: &mut EffectParams, index: u32, value: f32) -> bool {
    match index {
        effect_param::LIMITER => params.limiter = value >= 0.5,
        effect_param::THRESHOLD => params.threshold_db = value,
        effect_param::RATIO => params.ratio = value,
        effect_param::ATTACK => params.attack_ms = value,
        effect_param::RELEASE => params.release_ms = value,
        effect_param::MAKEUP => params.makeup_db = value,
        effect_param::GATE_THRESHOLD => params.gate_threshold_db = value,
        effect_param::GATE_RANGE => params.gate_range_db = value,
        effect_param::GATE_ATTACK => params.gate_attack_ms = value,
        effect_param::GATE_RELEASE => params.gate_release_ms = value,
        effect_param::GAIN => params.gain_db = value,
        index if index >= effect_param::EQ_BAND_BASE => {
            let Some(gain) = params
                .eq
                .get_mut((index - effect_param::EQ_BAND_BASE) as usize)
            else {
                return false;
            };
            *gain = value;
        }
        _ => return false,
    }
    true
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
