//! 主总线：所有轨道最终汇入的地方。
//!
//! 主总线不是一条 [`Track`](super::Track)：它没有片段、不能被删除，
//! 也不参与路由（拓扑排序不用把它当节点）。用固定字段表示，`Track.output`
//! 为 `None` 就天然是「送到主总线」，不必再约定一个魔术 id。
//!
//! 信号在最后一段的顺序是固定的：**汇总 → 主插入链 → 主推子 → 软限幅**。
//! 限幅必须在主推子之后：先限幅再推增益，拉高推子就会重新削顶。

use serde::{Deserialize, Serialize};

use super::effect::EffectSlot;
use super::gain::fader_factor;

/// 主总线在参数定位（自动化曲线、参数快照）里的 owner id。
///
/// 轨道 id 从 1 起发号（0 留给「未选中」），撞不到 `u64::MAX`，所以拿它当哨兵
/// 而不是给 `MasterBus` 添一个 id 字段：主总线固定存在、不可删除，没有别的
/// 身份问题要解决。
pub const MASTER_OWNER: u64 = u64::MAX;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MasterBus {
    /// 主推子（dB）。推到底视为 -∞。
    #[serde(default)]
    pub gain_db: f32,
    /// 主插入链，槽顺序即处理顺序。
    #[serde(default)]
    pub effects: Vec<EffectSlot>,
    /// 软限幅开关。默认开：老工程听感不变，也挡住多轨叠加后的越界。
    #[serde(default = "default_soft_limit")]
    pub soft_limit: bool,
}

impl Default for MasterBus {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            effects: Vec::new(),
            soft_limit: true,
        }
    }
}

fn default_soft_limit() -> bool {
    true
}

impl MasterBus {
    /// 主推子的线性系数。
    pub fn gain_factor(&self) -> f32 {
        fader_factor(self.gain_db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_master_is_transparent() {
        let master = MasterBus::default();
        assert_eq!(master.gain_factor(), 1.0);
        assert!(master.soft_limit);
        assert!(master.effects.is_empty());
    }

    #[test]
    fn missing_fields_fall_back_to_soft_limited() {
        let master: MasterBus = serde_json::from_str("{}").unwrap();
        assert!(master.soft_limit, "旧工程没有这个字段时按开启处理");
        assert_eq!(master.gain_db, 0.0);
    }

    #[test]
    fn a_fader_at_the_bottom_is_silence() {
        let master = MasterBus {
            gain_db: -60.0,
            ..Default::default()
        };
        assert_eq!(master.gain_factor(), 0.0);
    }
}
