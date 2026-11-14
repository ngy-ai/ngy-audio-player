//! 内置效果的参数表：每个可调标量叫什么、范围多少、怎么读写工程里的字段。
//!
//! 单独成文件是因为这张表是「编译期的常量表」，与对话框的布局、撤销、录制那套
//! 交互逻辑不是一类东西；混在一个文件里两边都不好读，也容易一起越过 700 行。
//!
//! 参数编号直接复用引擎里的 `effect_param` 常量，自动化名字复用
//! `ngy_daw::automation::effect`：三处各写一套魔数迟早会对不上。

use ngy_audio_engine::dsp::{EQ_BANDS, EQ_FREQUENCIES, EQ_RANGE_DB};
use ngy_daw::engine::effect_param;
use ngy_daw::project::{EffectKind, EffectParams};

/// 一个可调的标量参数。限幅开关与侧链不走这里：前者是布尔量，后者是对象引用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParamField {
    EqBand(usize),
    Threshold,
    Ratio,
    Attack,
    Release,
    Makeup,
    GateThreshold,
    GateRange,
    GateAttack,
    GateRelease,
    Gain,
}

impl ParamField {
    pub(super) fn for_kind(kind: &EffectKind) -> Vec<Self> {
        match kind {
            EffectKind::Eq => (0..EQ_BANDS).map(Self::EqBand).collect(),
            EffectKind::Compressor => vec![
                Self::Threshold,
                Self::Ratio,
                Self::Attack,
                Self::Release,
                Self::Makeup,
            ],
            EffectKind::Gate => vec![
                Self::GateThreshold,
                Self::GateRange,
                Self::GateAttack,
                Self::GateRelease,
            ],
            EffectKind::Gain => vec![Self::Gain],
            // 插件槽的参数是运行期从插件里枚举出来的，不在这份内置参数表里。
            EffectKind::Plugin(_) => Vec::new(),
        }
    }

    /// 参数编号，与混音器 `SlotStream::set_param` 用的是同一套常量。
    pub(super) fn param_id(self) -> u32 {
        match self {
            Self::EqBand(band) => effect_param::EQ_BAND_BASE + band as u32,
            Self::Threshold => effect_param::THRESHOLD,
            Self::Ratio => effect_param::RATIO,
            Self::Attack => effect_param::ATTACK,
            Self::Release => effect_param::RELEASE,
            Self::Makeup => effect_param::MAKEUP,
            Self::GateThreshold => effect_param::GATE_THRESHOLD,
            Self::GateRange => effect_param::GATE_RANGE,
            Self::GateAttack => effect_param::GATE_ATTACK,
            Self::GateRelease => effect_param::GATE_RELEASE,
            Self::Gain => effect_param::GAIN,
        }
    }

    /// 自动化里的参数名，与 `ngy_daw::automation::effect` 是同一套字符串。
    ///
    /// 工程文件里存名字，混音线程求值时换成编号；两边的映射只在 daw 里维护一份。
    pub(super) fn automation_id(self) -> String {
        use ngy_daw::automation::effect;
        match self {
            Self::EqBand(band) => effect::eq_band(band),
            Self::Threshold => effect::THRESHOLD.into(),
            Self::Ratio => effect::RATIO.into(),
            Self::Attack => effect::ATTACK.into(),
            Self::Release => effect::RELEASE.into(),
            Self::Makeup => effect::MAKEUP.into(),
            Self::GateThreshold => effect::GATE_THRESHOLD.into(),
            Self::GateRange => effect::GATE_RANGE.into(),
            Self::GateAttack => effect::GATE_ATTACK.into(),
            Self::GateRelease => effect::GATE_RELEASE.into(),
            Self::Gain => effect::GAIN.into(),
        }
    }

    /// `(最小, 最大, 步进)`，与 `dsp` 里的参数范围保持一致。
    pub(super) fn range(self) -> (f32, f32, f32) {
        match self {
            Self::EqBand(_) => (-EQ_RANGE_DB, EQ_RANGE_DB, 0.1),
            Self::Threshold => (-60.0, 0.0, 0.5),
            Self::Ratio => (1.0, 20.0, 0.1),
            Self::Attack => (0.1, 200.0, 0.1),
            Self::Release => (5.0, 2_000.0, 1.0),
            Self::Makeup => (0.0, 24.0, 0.5),
            Self::GateThreshold => (-80.0, 0.0, 1.0),
            Self::GateRange => (0.0, 60.0, 1.0),
            Self::GateAttack => (0.1, 100.0, 0.1),
            Self::GateRelease => (5.0, 2_000.0, 1.0),
            Self::Gain => (-24.0, 24.0, 0.5),
        }
    }

    pub(super) fn label(self) -> String {
        match self {
            Self::EqBand(band) => {
                frequency_label(EQ_FREQUENCIES.get(band).copied().unwrap_or_default())
            }
            Self::Threshold => "起控电平".into(),
            Self::Ratio => "压缩比".into(),
            Self::Attack => "起音".into(),
            Self::Release => "释放".into(),
            Self::Makeup => "补偿增益".into(),
            Self::GateThreshold => "门限".into(),
            Self::GateRange => "衰减量".into(),
            Self::GateAttack => "起音".into(),
            Self::GateRelease => "释放".into(),
            Self::Gain => "增益".into(),
        }
    }

    pub(super) fn format(self, value: f32) -> String {
        match self {
            Self::EqBand(_) | Self::Gain => format!("{value:+.1} dB"),
            Self::Ratio => format!("{value:.1} : 1"),
            Self::Threshold | Self::Makeup | Self::GateThreshold | Self::GateRange => {
                format!("{value:+.1} dB")
            }
            Self::Attack | Self::Release | Self::GateAttack | Self::GateRelease => {
                format!("{value:.0} ms")
            }
        }
    }

    pub(super) fn value(self, params: &EffectParams) -> f32 {
        match self {
            Self::EqBand(band) => params.eq.get(band).copied().unwrap_or_default(),
            Self::Threshold => params.threshold_db,
            Self::Ratio => params.ratio,
            Self::Attack => params.attack_ms,
            Self::Release => params.release_ms,
            Self::Makeup => params.makeup_db,
            Self::GateThreshold => params.gate_threshold_db,
            Self::GateRange => params.gate_range_db,
            Self::GateAttack => params.gate_attack_ms,
            Self::GateRelease => params.gate_release_ms,
            Self::Gain => params.gain_db,
        }
    }

    pub(super) fn apply(self, params: &mut EffectParams, value: f32) {
        match self {
            Self::EqBand(band) => {
                if let Some(gain) = params.eq.get_mut(band) {
                    *gain = value;
                }
            }
            Self::Threshold => params.threshold_db = value,
            Self::Ratio => params.ratio = value,
            Self::Attack => params.attack_ms = value,
            Self::Release => params.release_ms = value,
            Self::Makeup => params.makeup_db = value,
            Self::GateThreshold => params.gate_threshold_db = value,
            Self::GateRange => params.gate_range_db = value,
            Self::GateAttack => params.gate_attack_ms = value,
            Self::GateRelease => params.gate_release_ms = value,
            Self::Gain => params.gain_db = value,
        }
    }
}

fn frequency_label(frequency: f32) -> String {
    if frequency >= 1_000.0 {
        format!("{:.0}k", frequency / 1_000.0)
    } else {
        format!("{frequency:.0}")
    }
}
