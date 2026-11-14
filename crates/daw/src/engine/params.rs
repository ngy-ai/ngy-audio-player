//! 连续量参数通道：结构变化走 `Command::SetProject`，拖出来的连续值走这里。
//!
//! 两条路的分工是硬约定：
//!
//! * 加轨、删片段、换效果类型 —— **结构变化**，整份 `SetProject`，可以重建；
//! * 推子、声像、效果参数、自动化回放值 —— **连续量**，写进 [`ParamSnapshot`]，
//!   混音线程每块读一次，只重算系数，绝不重开解码器。
//!
//! 写入方只有 UI 线程（单写者），读取方是混音线程。为了让两边都不用加锁，
//! 每个槽用 seqlock：写者把序号 +1 表示「正在写」，写完再 +1 表示稳定；
//! 读者读到奇数或前后序号不一致就重读。因此不会出现「读到新 id 配旧值」
//! 这种半截状态，混音线程里也没有任何阻塞点。

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// 参数槽上限。按「轨道数 × 每轨参数数」估，200 轨 × 10 个参数也放得下。
/// 满了以后新参数直接丢弃：工程文件里仍然有值，只是这一块不会跟着动。
const MAX_PARAMS: usize = 2_048;

/// 参数种类。运行时用整数寻址，字符串只在模型与界面之间转换。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    /// 轨道推子（dB）。
    Gain,
    /// 轨道声像（-1..1）。
    Pan,
    /// 内置效果槽上的参数，编号见 [`effect_param`]。
    Effect(u32),
    /// 插件槽上的参数，编号是 `EffectSlot::plugin_params` 里的**下标**。
    ///
    /// 不用插件自己的 id 寻址：id 是任意 `u32`，塞不进固定的码位空间。
    /// 名字 → id → 下标只在混音线程按当前参数表查一次。
    Plugin(u32),
}

/// 效果槽参数的编号。混音器和界面共用这一套常量，避免两边各写一份魔数。
///
/// 布尔量在快照里也是 f32：0 表示关，大于等于 0.5 表示开（见 `SlotStream`）。
pub mod effect_param {
    /// 槽的旁通开关。
    pub const ENABLED: u32 = 0;
    pub const THRESHOLD: u32 = 1;
    pub const RATIO: u32 = 2;
    pub const ATTACK: u32 = 3;
    pub const RELEASE: u32 = 4;
    pub const MAKEUP: u32 = 5;
    pub const LIMITER: u32 = 6;
    pub const GATE_THRESHOLD: u32 = 7;
    pub const GATE_RANGE: u32 = 8;
    pub const GATE_ATTACK: u32 = 9;
    pub const GATE_RELEASE: u32 = 10;
    /// `EffectKind::Gain` 的增益（dB）。
    pub const GAIN: u32 = 11;
    /// EQ 段号的基址：第 `n` 段是 `EQ_BAND_BASE + n`。
    pub const EQ_BAND_BASE: u32 = 16;

    /// 自动化里的参数名 → 编号。名字见 [`crate::automation::effect`]。
    ///
    /// 认不出来返回 `None`：手改工程写错一个字母时，宁可那条曲线不生效，
    /// 也不要猜成别的参数。
    pub fn index_of(name: &str) -> Option<u32> {
        use crate::automation::effect as names;
        Some(match name {
            names::ENABLED => ENABLED,
            names::THRESHOLD => THRESHOLD,
            names::RATIO => RATIO,
            names::ATTACK => ATTACK,
            names::RELEASE => RELEASE,
            names::MAKEUP => MAKEUP,
            names::LIMITER => LIMITER,
            names::GATE_THRESHOLD => GATE_THRESHOLD,
            names::GATE_RANGE => GATE_RANGE,
            names::GATE_ATTACK => GATE_ATTACK,
            names::GATE_RELEASE => GATE_RELEASE,
            names::GAIN => GAIN,
            other => EQ_BAND_BASE.checked_add(u32::try_from(names::band_of(other)?).ok()?)?,
        })
    }

    /// 编号 → 自动化里的参数名。未知编号返回 `None`。
    pub fn name_of(index: u32) -> Option<String> {
        use crate::automation::effect as names;
        Some(match index {
            ENABLED => names::ENABLED.to_string(),
            THRESHOLD => names::THRESHOLD.to_string(),
            RATIO => names::RATIO.to_string(),
            ATTACK => names::ATTACK.to_string(),
            RELEASE => names::RELEASE.to_string(),
            MAKEUP => names::MAKEUP.to_string(),
            LIMITER => names::LIMITER.to_string(),
            GATE_THRESHOLD => names::GATE_THRESHOLD.to_string(),
            GATE_RANGE => names::GATE_RANGE.to_string(),
            GATE_ATTACK => names::GATE_ATTACK.to_string(),
            GATE_RELEASE => names::GATE_RELEASE.to_string(),
            GAIN => names::GAIN.to_string(),
            index if index >= EQ_BAND_BASE => names::eq_band((index - EQ_BAND_BASE) as usize),
            _ => return None,
        })
    }
}

impl ParamKind {
    /// 内置效果参数占 `0x100..0x200`，插件参数从 `0x200` 起再开 256 个码位
    /// （`MAX_PLUGIN_PARAMS`）。两段不重叠，混音线程只看码位就能分派。
    const PLUGIN_CODE_BASE: u32 = 0x200;

    fn code(&self) -> u32 {
        match self {
            Self::Gain => 0,
            Self::Pan => 1,
            Self::Effect(index) => 0x100 + index,
            Self::Plugin(index) => Self::PLUGIN_CODE_BASE + index,
        }
    }

    fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Gain),
            1 => Some(Self::Pan),
            code if code >= Self::PLUGIN_CODE_BASE => {
                Some(Self::Plugin(code - Self::PLUGIN_CODE_BASE))
            }
            code if code >= 0x100 => Some(Self::Effect(code - 0x100)),
            _ => None,
        }
    }
}

/// 主总线在参数快照里的 owner。
///
/// 常量定义在工程模型里（自动化曲线用的是同一个 id），这里转出去，
/// 免得参数层与自动化层各拿一个哨兵。
pub use crate::project::MASTER_OWNER;

/// 参数的完整定位。`slot` 为 0 表示轨道级参数。
///
/// 寻址用对象 id，不用数组下标：删掉一条轨之后下标会整体错位，
/// 而 id 指向的对象如果没了，快照里就查不到值，参数自动回到工程里的值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamKey {
    pub owner: u64,
    pub slot: u64,
    pub kind: ParamKind,
}

impl ParamKey {
    pub fn track_gain(owner: u64) -> Self {
        Self {
            owner,
            slot: 0,
            kind: ParamKind::Gain,
        }
    }

    pub fn track_pan(owner: u64) -> Self {
        Self {
            owner,
            slot: 0,
            kind: ParamKind::Pan,
        }
    }

    pub fn effect(owner: u64, slot: u64, param: u32) -> Self {
        Self {
            owner,
            slot,
            kind: ParamKind::Effect(param),
        }
    }

    /// 主推子。
    pub fn master_gain() -> Self {
        Self {
            owner: MASTER_OWNER,
            slot: 0,
            kind: ParamKind::Gain,
        }
    }

    /// 主总线插入链上的参数。
    pub fn master_effect(slot: u64, param: u32) -> Self {
        Self {
            owner: MASTER_OWNER,
            slot,
            kind: ParamKind::Effect(param),
        }
    }

    /// 插件槽上的参数。`index` 是该槽参数表里的下标。
    pub fn plugin(owner: u64, slot: u64, index: u32) -> Self {
        Self {
            owner,
            slot,
            kind: ParamKind::Plugin(index),
        }
    }

    /// 主总线插件槽上的参数。
    pub fn master_plugin(slot: u64, index: u32) -> Self {
        Self {
            owner: MASTER_OWNER,
            slot,
            kind: ParamKind::Plugin(index),
        }
    }
}

/// 一个槽。`seq` 是 seqlock 的序号，其余字段在 `seq` 为偶数时才是稳定值。
struct Entry {
    seq: AtomicU64,
    owner: AtomicU64,
    slot: AtomicU64,
    kind: AtomicU32,
    value: AtomicU32,
}

impl Entry {
    fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            owner: AtomicU64::new(0),
            slot: AtomicU64::new(0),
            kind: AtomicU32::new(0),
            value: AtomicU32::new(0),
        }
    }
}

/// 一份读得出、写不卡的参数快照。
///
/// 整个结构在构造时一次性分配，运行时只改原子量：`set` 不分配，
/// `value` 是线性扫描也不分配，所以可以放心在混音线程每块调一次。
pub struct ParamSnapshot {
    /// 全局版本号。任何一次写入都会 +1，读者据此决定要不要重新取系数。
    version: AtomicU64,
    /// 已经占用的槽数。单写者顺序追加，读者按 Acquire 读到的值不会回退。
    len: AtomicUsize,
    entries: Vec<Entry>,
}

impl Default for ParamSnapshot {
    fn default() -> Self {
        Self::new()
    }
}

impl ParamSnapshot {
    pub fn new() -> Self {
        Self {
            version: AtomicU64::new(1),
            len: AtomicUsize::new(0),
            entries: (0..MAX_PARAMS).map(|_| Entry::new()).collect(),
        }
    }

    /// 当前版本号。版本没变就可以跳过整套系数重算。
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// 写入一个参数值。只允许 UI 线程调用（单写者）。
    pub fn set(&self, key: ParamKey, value: f32) {
        let code = key.kind.code();
        match self.find(key, code) {
            Some(index) => self.write(index, key, code, value),
            None => {
                let index = self.len.load(Ordering::Relaxed);
                if index >= MAX_PARAMS {
                    return;
                }
                self.write(index, key, code, value);
                // 先写内容再发布长度：读者看到新长度时内容已经稳定。
                self.len.store(index + 1, Ordering::Release);
            }
        }
        self.version.fetch_add(1, Ordering::Release);
    }

    /// 读一个参数值。混音线程调用，不分配、不加锁。
    pub fn value(&self, key: ParamKey) -> Option<f32> {
        let code = key.kind.code();
        let index = self.find(key, code)?;
        self.read(index).map(|entry| entry.3)
    }

    /// 遍历所有已写入的参数。
    ///
    /// 混音线程在版本变化时用一次扫描把全部改动套上：逐个参数查表是
    /// 「参数数 × 槽数」次，扫描是「槽数 × 轨道数」，后者更省。
    pub fn for_each(&self, mut visit: impl FnMut(ParamKey, f32)) {
        let len = self.len.load(Ordering::Acquire);
        for index in 0..len {
            let Some((owner, slot, code, value)) = self.read(index) else {
                continue;
            };
            let Some(kind) = ParamKind::from_code(code) else {
                continue;
            };
            visit(ParamKey { owner, slot, kind }, value);
        }
    }

    /// 已占用的槽数，只给测试和诊断用。
    pub fn claimed(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }

    fn find(&self, key: ParamKey, code: u32) -> Option<usize> {
        let len = self.len.load(Ordering::Acquire);
        (0..len).find(|&index| {
            self.read(index).is_some_and(|(owner, slot, kind, _)| {
                owner == key.owner && slot == key.slot && kind == code
            })
        })
    }

    /// seqlock 读：读到一半被改写就重读。
    fn read(&self, index: usize) -> Option<(u64, u64, u32, f32)> {
        let entry = self.entries.get(index)?;
        for _ in 0..8 {
            let before = entry.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                // 正在写，下一轮再看。
                continue;
            }
            let owner = entry.owner.load(Ordering::Relaxed);
            let slot = entry.slot.load(Ordering::Relaxed);
            let kind = entry.kind.load(Ordering::Relaxed);
            let value = entry.value.load(Ordering::Relaxed);
            if entry.seq.load(Ordering::Acquire) == before {
                return Some((owner, slot, kind, f32::from_bits(value)));
            }
        }
        None
    }

    fn write(&self, index: usize, key: ParamKey, code: u32, value: f32) {
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        let seq = entry.seq.load(Ordering::Relaxed);
        entry.seq.store(seq + 1, Ordering::Release);
        entry.owner.store(key.owner, Ordering::Relaxed);
        entry.slot.store(key.slot, Ordering::Relaxed);
        entry.kind.store(code, Ordering::Relaxed);
        entry.value.store(value.to_bits(), Ordering::Relaxed);
        entry.seq.store(seq + 2, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn missing_params_read_as_none() {
        let params = ParamSnapshot::new();
        assert_eq!(params.value(ParamKey::track_gain(1)), None);
    }

    #[test]
    fn rewriting_a_parameter_reuses_the_same_slot() {
        let params = ParamSnapshot::new();
        let key = ParamKey::track_gain(7);
        for step in 0..100 {
            params.set(key, step as f32);
        }
        assert_eq!(params.claimed(), 1, "同一个参数不该每次占新槽");
        assert_eq!(params.value(key), Some(99.0));
    }

    #[test]
    fn effect_param_names_round_trip() {
        use crate::automation::effect as names;
        let cases = [
            (effect_param::ENABLED, names::ENABLED),
            (effect_param::THRESHOLD, names::THRESHOLD),
            (effect_param::RATIO, names::RATIO),
            (effect_param::ATTACK, names::ATTACK),
            (effect_param::RELEASE, names::RELEASE),
            (effect_param::MAKEUP, names::MAKEUP),
            (effect_param::LIMITER, names::LIMITER),
            (effect_param::GATE_THRESHOLD, names::GATE_THRESHOLD),
            (effect_param::GATE_RANGE, names::GATE_RANGE),
            (effect_param::GATE_ATTACK, names::GATE_ATTACK),
            (effect_param::GATE_RELEASE, names::GATE_RELEASE),
            (effect_param::GAIN, names::GAIN),
        ];
        for (index, name) in cases {
            assert_eq!(effect_param::index_of(name), Some(index), "{name}");
            assert_eq!(effect_param::name_of(index).as_deref(), Some(name));
        }

        // EQ 段是动态名字：第 n 段固定写成 `eq.<n>`。
        let index = effect_param::EQ_BAND_BASE + 5;
        assert_eq!(effect_param::name_of(index).as_deref(), Some("eq.5"));
        assert_eq!(effect_param::index_of("eq.5"), Some(index));
    }

    #[test]
    fn unknown_effect_param_names_are_rejected() {
        for name in ["", "eq", "eq.x", "eq.", "gain_", "Gain"] {
            assert_eq!(effect_param::index_of(name), None, "{name} 不该被认出来");
        }
        // 12..16 是没定义的空号；EQ 基址之后一律当作段号。
        assert_eq!(effect_param::name_of(effect_param::GAIN + 1), None);
    }

    #[test]
    fn different_parameters_live_side_by_side() {
        let params = ParamSnapshot::new();
        params.set(ParamKey::track_gain(1), -6.0);
        params.set(ParamKey::track_pan(1), 0.5);
        params.set(ParamKey::effect(1, 9, 2), -3.0);

        assert_eq!(params.value(ParamKey::track_gain(1)), Some(-6.0));
        assert_eq!(params.value(ParamKey::track_pan(1)), Some(0.5));
        assert_eq!(params.value(ParamKey::effect(1, 9, 2)), Some(-3.0));
        assert_eq!(params.value(ParamKey::effect(1, 9, 3)), None);
        assert_eq!(params.claimed(), 3);
    }

    #[test]
    fn version_bumps_on_every_write() {
        let params = ParamSnapshot::new();
        let before = params.version();
        params.set(ParamKey::track_gain(1), 0.0);
        params.set(ParamKey::track_gain(1), 1.0);
        assert_eq!(params.version(), before + 2);
    }

    #[test]
    fn reader_never_sees_a_value_go_backwards() {
        // 单写者 + 单读者：读者看到过的最大值只该往前推，
        // 出现回退就说明读到了半截状态。
        let params = Arc::new(ParamSnapshot::new());
        let key = ParamKey::track_gain(3);
        params.set(key, 0.0);

        let writer = {
            let params = params.clone();
            std::thread::spawn(move || {
                for step in 1..=200_000u32 {
                    params.set(key, step as f32);
                }
            })
        };

        let mut highest = 0.0f32;
        while !writer.is_finished() {
            if let Some(value) = params.value(key) {
                assert!(value >= highest, "读到回退的值 {value} < {highest}");
                highest = value;
            }
        }
        writer.join().unwrap();
        // 循环可能在最后一次写入落盘前退出，最终值单独再读一次。
        assert_eq!(params.value(key), Some(200_000.0));
        assert_eq!(params.claimed(), 1);
    }
}
