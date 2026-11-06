//! 插入效果与发送。
//!
//! 这里的参数都是**可序列化的普通值**，进工程文件；运行时的原子量
//! （`ngy_audio_engine::dsp::FxParams`）只活在混音线程里，不进工程文件——
//! 否则每次拖推子都要改盘上的 JSON。

use ngy_audio_engine::dsp::EQ_BANDS;
use serde::{Deserialize, Serialize};

/// 内置效果类型。插件宿主是另一条路（M1-9），不在这里预留半成品接口。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectKind {
    /// 10 段均衡。
    Eq,
    /// 压缩 / 限幅（`limiter` 开关决定走哪条）。
    Compressor,
    /// 噪声门。
    Gate,
    /// 纯增益。
    Gain,
}

impl EffectKind {
    /// 界面上显示的名字。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Eq => "均衡",
            Self::Compressor => "压缩",
            Self::Gate => "噪声门",
            Self::Gain => "增益",
        }
    }
}

/// 效果参数。各类型共用一份扁平结构：字段少、存盘直观，
/// 比给每个类型配一个 enum 变体更好做界面绑定。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectParams {
    /// 10 段均衡的增益（dB）。
    #[serde(default)]
    pub eq: [f32; EQ_BANDS],
    /// 压缩器起控电平（dBFS）。
    #[serde(default = "default_threshold_db")]
    pub threshold_db: f32,
    /// 压缩比，1.0 表示不压缩。
    #[serde(default = "default_ratio")]
    pub ratio: f32,
    #[serde(default = "default_attack_ms")]
    pub attack_ms: f32,
    #[serde(default = "default_release_ms")]
    pub release_ms: f32,
    #[serde(default)]
    pub makeup_db: f32,
    /// 限幅模式：压缩比视为无穷大、攻击时间压到极短。
    #[serde(default)]
    pub limiter: bool,
    #[serde(default = "default_gate_threshold_db")]
    pub gate_threshold_db: f32,
    #[serde(default = "default_gate_range_db")]
    pub gate_range_db: f32,
    #[serde(default = "default_gate_attack_ms")]
    pub gate_attack_ms: f32,
    #[serde(default = "default_gate_release_ms")]
    pub gate_release_ms: f32,
    /// `EffectKind::Gain` 用的增益（dB）。
    #[serde(default)]
    pub gain_db: f32,
    /// 侧链检测源（另一条轨的 id）。`None` 表示用自己检测。
    ///
    /// 只影响压缩器与噪声门的检测，不影响被处理的信号；被拒的配置（源不存在、
    /// 指向自己、和路由一起成环）在 `Project::validate` 里拦下。
    #[serde(default)]
    pub sidechain: Option<u64>,
}

impl Default for EffectParams {
    fn default() -> Self {
        Self {
            eq: [0.0; EQ_BANDS],
            threshold_db: default_threshold_db(),
            ratio: default_ratio(),
            attack_ms: default_attack_ms(),
            release_ms: default_release_ms(),
            makeup_db: 0.0,
            limiter: false,
            gate_threshold_db: default_gate_threshold_db(),
            gate_range_db: default_gate_range_db(),
            gate_attack_ms: default_gate_attack_ms(),
            gate_release_ms: default_gate_release_ms(),
            gain_db: 0.0,
            sidechain: None,
        }
    }
}

fn default_threshold_db() -> f32 {
    -18.0
}

fn default_ratio() -> f32 {
    2.0
}

fn default_attack_ms() -> f32 {
    10.0
}

fn default_release_ms() -> f32 {
    120.0
}

fn default_gate_threshold_db() -> f32 {
    -60.0
}

fn default_gate_range_db() -> f32 {
    12.0
}

fn default_gate_attack_ms() -> f32 {
    5.0
}

fn default_gate_release_ms() -> f32 {
    150.0
}

/// 链上的一个槽。旁通时整段直通，不跑滤波。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EffectSlot {
    pub id: u64,
    pub kind: EffectKind,
    /// 新加的槽默认是开的；旁通要显式点。
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub params: EffectParams,
    /// 这个槽自报的处理延迟（帧）。内置效果逐样本处理，全是 0；插件宿主
    /// （M1-9）按插件自报的值填，混音器据此做延迟补偿（PDC）。
    ///
    /// 必须与真实延迟一致：写大了这条路径会被往后推，写小了会被提前，
    /// 两种都比不补偿更难听出来是哪里错了。
    #[serde(default)]
    pub latency_frames: u32,
}

impl EffectSlot {
    pub fn new(id: u64, kind: EffectKind) -> Self {
        Self {
            id,
            kind,
            enabled: true,
            params: EffectParams::default(),
            latency_frames: 0,
        }
    }
}

/// 单个槽允许声明的延迟上限（秒）。手改 JSON 写个 1e9 会让混音器为每轨
/// 分配几 GB 的延迟线，加载时就得拦下。
pub const MAX_LATENCY_SECS: u32 = 2;

fn default_enabled() -> bool {
    true
}

/// 一条发送：把这一轨的信号按比例送到另一条总线。
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Send {
    pub id: u64,
    /// 目标总线轨的 id。
    pub target: u64,
    /// 发送量（dB）。`None` 表示 -∞，也就是这条发送完全没有信号。
    ///
    /// 不拿 -1000 dB 之类的魔法值当 -∞：那种值一旦进了乘法和界面显示，
    /// 就再也分不清「很小」和「没有」。
    #[serde(default = "default_send_gain")]
    pub gain_db: Option<f32>,
    /// 从推子之前取信号还是之后取。默认 post-fader：
    /// 拉下推子时，混响尾巴跟着一起消失，符合直觉。
    #[serde(default)]
    pub pre_fader: bool,
}

impl Send {
    pub fn new(id: u64, target: u64, gain_db: Option<f32>, pre_fader: bool) -> Self {
        Self {
            id,
            target,
            gain_db,
            pre_fader,
        }
    }
}

fn default_send_gain() -> Option<f32> {
    // 老文件没有这个字段时按 0 dB 处理；None 是显式的 -∞，不能被当成默认值。
    Some(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_slot_is_enabled_with_default_params() {
        let slot = EffectSlot::new(7, EffectKind::Compressor);
        assert!(slot.enabled);
        assert_eq!(slot.params, EffectParams::default());
        assert_eq!(slot.params.ratio, 2.0);
    }

    #[test]
    fn missing_params_fall_back_to_defaults() {
        let json = r#"{"id":3,"kind":"Gate"}"#;
        let slot: EffectSlot = serde_json::from_str(json).unwrap();
        assert!(slot.enabled, "旧文件里没有 enabled 时按开启处理");
        assert_eq!(slot.params.gate_range_db, 12.0);
    }

    #[test]
    fn sends_default_to_post_fader() {
        let send = Send::new(1, 9, Some(-6.0), false);
        assert!(!send.pre_fader);
        let json = r#"{"id":1,"target":9}"#;
        let parsed: Send = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.gain_db, Some(0.0), "缺省是 0 dB，不是 -∞");
        assert!(!parsed.pre_fader);
    }

    #[test]
    fn a_closed_send_round_trips_as_none() {
        let json = r#"{"id":1,"target":9,"gain_db":null}"#;
        let parsed: Send = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.gain_db, None);
    }
}
