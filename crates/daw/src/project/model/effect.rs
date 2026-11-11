//! 插入效果与发送。
//!
//! 这里的参数都是**可序列化的普通值**，进工程文件；运行时的原子量
//! （`ngy_audio_engine::dsp::FxParams`）只活在混音线程里，不进工程文件——
//! 否则每次拖推子都要改盘上的 JSON。

use std::path::PathBuf;

use ngy_audio_engine::dsp::EQ_BANDS;
use serde::{Deserialize, Serialize};

/// 插入效果的类型。
///
/// 内置效果是单位变体，插件槽自带定位信息（ADR 0009）。`Copy` 因为后者而去掉：
/// 插件槽带 `PathBuf` / `String`，长度不定，按值到处传会变成隐式分配。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectKind {
    /// 10 段均衡。
    Eq,
    /// 压缩 / 限幅（`limiter` 开关决定走哪条）。
    Compressor,
    /// 噪声门。
    Gate,
    /// 纯增益。
    Gain,
    /// 第三方 CLAP 插件。工程里存的是「哪个动态库里的哪个插件」，不是插件状态；
    /// 状态块在 [`EffectSlot::plugin_state`] 上。
    Plugin(PluginRef),
}

impl EffectKind {
    /// 界面上显示的名字。
    pub fn label(&self) -> &str {
        match self {
            Self::Eq => "均衡",
            Self::Compressor => "压缩",
            Self::Gate => "噪声门",
            Self::Gain => "增益",
            Self::Plugin(plugin) => plugin.label(),
        }
    }

    /// 内置效果吃 [`EffectParams`] 那份扁平参数表，插件槽吃插件自报的参数。
    /// 两条路不能混：插件的参数名是运行期从插件里枚举出来的，进不了编译期字段。
    pub fn is_builtin(&self) -> bool {
        !matches!(self, Self::Plugin(_))
    }

    /// 插件槽的定位信息；内置效果返回 `None`。
    pub fn plugin(&self) -> Option<&PluginRef> {
        match self {
            Self::Plugin(plugin) => Some(plugin),
            _ => None,
        }
    }
}

/// 指向一个 CLAP 插件：动态库路径 + 插件 id。
///
/// 只记定位信息，不记「插件是否还在」。找不到动态库或插件 id 时整个槽旁通、
/// 界面点名提示，参数与状态块原样留在工程里（ADR 0009）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRef {
    /// 动态库路径。可以是相对路径，按工程文件所在目录解析（与 `Clip::source`
    /// 同一套规则）；换机器后指不到就按「插件缺失」处理。
    pub path: PathBuf,
    /// 库里的插件 id（`clap_plugin_descriptor::id`）。一个 `.clap` 里可能有好几个插件。
    pub id: String,
    /// 扫描时记下的显示名。只用于找不到插件时的提示与界面标签，
    /// 换了插件版本名字变了也不影响加载。
    #[serde(default)]
    pub name: String,
}

impl PluginRef {
    pub fn new(path: impl Into<PathBuf>, id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            id: id.into(),
            name: name.into(),
        }
    }

    /// 界面上显示的名字。名字为空时退回泛称，别在通道条上留一片空白。
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            "插件"
        } else {
            &self.name
        }
    }
}

/// 插件自报的一个参数（`clap_plugin_params`）。
///
/// 枚举一次就存进工程：界面画滑块、自动化把 `clap:<id>` 换成下标，都不必再问插件。
/// 插件实例只活在混音线程，界面拿不到；把它当纯数据看，和 [`PluginRef`] 一样。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginParam {
    /// 插件给的稳定 id，自动化里写成 `clap:<id>`。插件不该改它，改了曲线就断了。
    pub id: u32,
    /// 显示名。空名字退回 id，别在面板上留一片空白。
    #[serde(default)]
    pub name: String,
    /// 模块路径（`Oscillators/Wavetable 1`），空表示没有分组。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub module: String,
    pub min: f32,
    pub max: f32,
    /// 插件给的默认值。
    pub default: f32,
    /// 当前手动值。拖滑块松手 / 存盘时落在这里。
    ///
    /// 插件自己的状态块里也有一份；v1 不给插件 GUI，改参数的入口只有这里，
    /// 所以两边不会分叉。打开工程时以实例读回的值优先，见 `SlotStream::new`。
    #[serde(default)]
    pub value: f32,
    /// 步进参数（整数档）。
    #[serde(default)]
    pub stepped: bool,
    /// 能不能画自动化曲线。插件说不行就不给「曲线」入口。
    #[serde(default = "default_true")]
    pub automatable: bool,
}

impl PluginParam {
    /// 面板与曲线上显示的名字。
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            format!("参数 {}", self.id)
        } else {
            self.name.clone()
        }
    }

    /// 夹进插件声明的范围。手改的 JSON、越界的老曲线都要经过这里，
    /// 否则参数会跑到插件没定义的地方，行为不可预期。
    pub fn clamp(&self, value: f32) -> f32 {
        if value.is_nan() {
            return self.default;
        }
        value.clamp(self.min.min(self.max), self.max.max(self.min))
    }

    /// 形状是否一致：id、名字、范围、步进。**不算当前值**——
    /// 值变了就地同步，形状变了才需要重建插件实例。
    pub fn same_shape(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.min == other.min
            && self.max == other.max
            && self.stepped == other.stepped
            && self.automatable == other.automatable
    }
}

/// 两组参数描述的形状是否一致。见 [`PluginParam::same_shape`]。
pub fn same_param_layout(left: &[PluginParam], right: &[PluginParam]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(current, next)| current.same_shape(next))
}

/// 一个槽最多记多少个插件参数。
///
/// 上限同时是参数快照里插件编号的空间（`ParamKind::Plugin` 占 256 个码位），
/// 再多也画不进面板；超出的参数不落工程，插件照样按自己的默认值跑。
pub const MAX_PLUGIN_PARAMS: usize = 256;

/// 参数名的长度上限（字符）。插件把整段说明塞进名字时，面板与曲线标题都会被撑坏。
pub const MAX_PLUGIN_PARAM_NAME: usize = 96;

fn default_true() -> bool {
    true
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
    /// 插件状态块（插件自己吐出来的二进制，base64 存）。
    ///
    /// 只在插件标脏的那次存盘里刷新。找不到插件时原样留着：换个机器找回插件，
    /// 用户的音色还在，不该因为一次打开的机器上没有插件就被抹掉。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_state: Option<String>,
    /// 插件自报的参数表。加槽时枚举一次，内置效果恒为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_params: Vec<PluginParam>,
}

impl EffectSlot {
    pub fn new(id: u64, kind: EffectKind) -> Self {
        Self {
            id,
            kind,
            enabled: true,
            params: EffectParams::default(),
            latency_frames: 0,
            plugin_state: None,
            plugin_params: Vec::new(),
        }
    }

    /// 按插件参数 id 找它在参数表里的下标。
    ///
    /// 快照与自动化都用下标寻址（插件 id 是任意 u32，进不了固定码位），
    /// 名字 → id → 下标这一层只在这里做一次。
    pub fn plugin_param_index(&self, id: u32) -> Option<usize> {
        self.plugin_params.iter().position(|param| param.id == id)
    }
}

/// 单个槽允许声明的延迟上限（秒）。手改 JSON 写个 1e9 会让混音器为每轨
/// 分配几 GB 的延迟线，加载时就得拦下。
pub const MAX_LATENCY_SECS: u32 = 2;

/// 单个插件状态块的上限（字节，未编码）。进程内的效果器状态是几百字节到几十 KB，
/// 2 MB 已经足够宽松；再大的多半是插件把自己的采样数据塞进来了，
/// 那种块进 JSON 会让存盘卡到不可用。
pub const MAX_PLUGIN_STATE_BYTES: usize = 2 * 1024 * 1024;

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

    #[test]
    fn builtin_kinds_keep_their_old_json_shape() {
        // 老工程里 `"kind":"Gate"` 就是三个字母，加了插件变体也不能变成对象。
        assert_eq!(
            serde_json::to_string(&EffectKind::Gate).unwrap(),
            r#""Gate""#
        );
        let parsed: EffectKind = serde_json::from_str(r#""Compressor""#).unwrap();
        assert_eq!(parsed, EffectKind::Compressor);
        assert!(parsed.is_builtin());
        assert!(parsed.plugin().is_none());
        assert_eq!(parsed.label(), "压缩");
    }

    #[test]
    fn a_plugin_slot_round_trips_with_its_locator() {
        let kind = EffectKind::Plugin(PluginRef::new("plugins/fx.clap", "com.example.fx", "混响"));
        let json = serde_json::to_string(&kind).unwrap();
        let parsed: EffectKind = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, kind);
        assert!(!parsed.is_builtin());
        assert_eq!(parsed.label(), "混响");

        let slot = EffectSlot::new(3, kind);
        let json = serde_json::to_string(&slot).unwrap();
        let parsed: EffectSlot = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.plugin_state, None, "没存过状态时不该凭空多一块");
        assert!(parsed.kind.plugin().is_some());
    }

    #[test]
    fn a_nameless_plugin_still_shows_something() {
        let plugin = PluginRef::new("fx.clap", "id", "");
        assert_eq!(plugin.label(), "插件");
    }
}
