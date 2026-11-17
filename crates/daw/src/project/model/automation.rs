//! 自动化：某个参数随时间变化的曲线。
//!
//! 这一层只有数据与求值所需的字段，读写的时序（哪个块取哪些点）在
//! `engine` 里决定；求值函数见 `crate::automation`（A2-1 落地）。
//! 位置一律是工程帧，点之间靠曲线类型插值。

use serde::{Deserialize, Serialize};

use crate::time::Frames;

/// 一个参数的定位。
///
/// `slot_id` 为 0 表示轨道级参数（推子、声像）；非 0 时指向该轨上的效果槽。
/// `param_id` 用字符串常量而不是数组下标：删掉一个槽或一段 EQ 之后，
/// 下标会整体错位，而字符串指向的参数不会凭空变成别的参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamTarget {
    pub owner_id: u64,
    #[serde(default)]
    pub slot_id: u64,
    pub param_id: String,
}

impl ParamTarget {
    /// 轨道级参数（推子、声像这种）。
    pub fn track_param(owner_id: u64, param_id: impl Into<String>) -> Self {
        Self {
            owner_id,
            slot_id: 0,
            param_id: param_id.into(),
        }
    }

    /// 效果槽上的参数。
    pub fn slot_param(owner_id: u64, slot_id: u64, param_id: impl Into<String>) -> Self {
        Self {
            owner_id,
            slot_id,
            param_id: param_id.into(),
        }
    }

    /// 主总线级参数（主推子）。
    pub fn master_param(param_id: impl Into<String>) -> Self {
        Self {
            owner_id: super::MASTER_OWNER,
            slot_id: 0,
            param_id: param_id.into(),
        }
    }

    /// 主总线插入链上的参数。
    pub fn master_slot_param(slot_id: u64, param_id: impl Into<String>) -> Self {
        Self {
            owner_id: super::MASTER_OWNER,
            slot_id,
            param_id: param_id.into(),
        }
    }
}

/// 相邻两点之间的过渡方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Curve {
    /// 直线。
    #[default]
    Linear,
    /// 保持前一个点的值到下一个点，适合开关量。
    Hold,
    /// 指数过渡：音量这类按 dB 听感线性的量用它更自然。
    Exponential,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    pub position: Frames,
    pub value: f32,
    /// 这一点到下一个点之间怎么过渡。
    #[serde(default)]
    pub curve: Curve,
}

impl AutomationPoint {
    pub fn new(position: Frames, value: f32) -> Self {
        Self {
            position,
            value,
            curve: Curve::Linear,
        }
    }
}

/// 自动化读写模式。
///
/// 除 `Off` 之外的模式都回放曲线；`Touch` / `Latch` / `Write` 还额外接管写入，
/// 三者的区别只在「什么时候起笔、什么时候收笔」，采样规则由混音线程统一按
/// 当前的手动值来做。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationMode {
    /// 不读也不写，参数保持手动值。
    #[default]
    Off,
    /// 只回放曲线。
    Read,
    /// 按住时写、松手回到原曲线。
    Touch,
    /// 碰一下之后一直写，直到停播或者切走模式。
    Latch,
    /// 播放一开始就写，不用碰推子。
    Write,
}

impl AutomationMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Off => "关",
            Self::Read => "读",
            Self::Touch => "触摸",
            Self::Latch => "锁存",
            Self::Write => "写",
        }
    }
}

/// 一条自动化轨：一个参数一条，点是排序后的采样。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutomationLane {
    pub id: u64,
    pub target: ParamTarget,
    #[serde(default)]
    pub mode: AutomationMode,
    #[serde(default)]
    pub points: Vec<AutomationPoint>,
}

impl AutomationLane {
    pub fn new(id: u64, target: ParamTarget) -> Self {
        Self {
            id,
            target,
            mode: AutomationMode::Read,
            points: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_and_slot_targets_differ_only_by_slot_id() {
        assert_eq!(ParamTarget::track_param(3, "gain").slot_id, 0);
        assert_eq!(ParamTarget::slot_param(3, 7, "gain").slot_id, 7);
    }

    #[test]
    fn master_targets_address_the_master_bus() {
        let gain = ParamTarget::master_param("gain");
        assert_eq!(gain.owner_id, crate::project::MASTER_OWNER);
        assert_eq!(gain.slot_id, 0);

        let slot = ParamTarget::master_slot_param(7, "gain");
        assert_eq!(slot.owner_id, crate::project::MASTER_OWNER);
        assert_eq!(slot.slot_id, 7);
    }

    #[test]
    fn lane_defaults_to_read_mode_with_linear_points() {
        let lane = AutomationLane::new(1, ParamTarget::track_param(3, "gain"));
        assert_eq!(lane.mode, AutomationMode::Read);
        assert_eq!(AutomationPoint::new(10, 0.5).curve, Curve::Linear);
    }

    #[test]
    fn lane_round_trips_through_json() {
        let mut lane = AutomationLane::new(1, ParamTarget::slot_param(3, 7, "eq.2"));
        lane.points.push(AutomationPoint::new(0, -60.0));
        lane.points.push(AutomationPoint {
            position: 48_000,
            value: 0.0,
            curve: Curve::Hold,
        });

        let json = serde_json::to_string(&lane).unwrap();
        let parsed: AutomationLane = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.target, lane.target);
        assert_eq!(parsed.points, lane.points);
    }

    #[test]
    fn missing_mode_reads_as_off() {
        // 手写工程文件时常常只写目标与点；缺 mode 不能当成回放，
        // 否则用户没开自动化却听到参数在动。
        let json = r#"{"id":1,"target":{"owner_id":3,"param_id":"gain"},"points":[]}"#;
        let lane: AutomationLane = serde_json::from_str(json).unwrap();
        assert_eq!(lane.mode, AutomationMode::Off);
        assert_eq!(lane.target.slot_id, 0);
    }
}
