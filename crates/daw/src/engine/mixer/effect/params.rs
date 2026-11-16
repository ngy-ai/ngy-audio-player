//! 内置效果参数的读写表：索引 → 工程里的字段，以及范围归一化。
//!
//! 从 `effect` 拆出来：那边管「一块样本怎么过链路」，这里只管「第几号参数对应哪个字段」。
//! 表只有一份，混音器和界面读同一套编号（`params::effect_param`）。

use crate::engine::params::effect_param;
use crate::project::EffectParams;

/// 插件参数的生效值：自动化覆盖优先，没有覆盖就是手动值。
///
/// 拆成自由函数是为了让调用方只借两个字段，不必借整个 `SlotStream`——
/// 推事件时同时还要可变借用实例。
pub(super) fn effective_plugin_value(auto: &[(u32, f32)], values: &[f32], index: u32) -> f32 {
    match auto.iter().find(|(known, _)| *known == index) {
        Some((_, value)) => *value,
        None => values.get(index as usize).copied().unwrap_or_default(),
    }
}

/// 布尔量在快照里也是 f32：曲线给 0.7 和 1.0 都算「开」，先归一化再比较，
/// 否则同一个「开」会每块都让系数重算一次。
pub(super) fn normalize_param(index: u32, value: f32) -> f32 {
    match index {
        effect_param::ENABLED | effect_param::LIMITER => f32::from(u8::from(value >= 0.5)),
        _ => value,
    }
}

/// 从 `EffectParams` 读一个参数。旁通开关不在里面（见 `SlotStream::enabled`）。
pub(super) fn read_param(params: &EffectParams, index: u32) -> Option<f32> {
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
pub(super) fn write_param(params: &mut EffectParams, index: u32, value: f32) -> bool {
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
