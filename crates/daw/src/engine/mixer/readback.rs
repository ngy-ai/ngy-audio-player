//! 自动化回放值的回读通道：混音线程每块写一次，界面按自己的帧率读走显示。
//!
//! 为什么不让界面自己按曲线求值：
//!
//! * 正在写入的曲线这一块由手上的推子接管，曲线值并没有生效，自己算会显示
//!   一个根本没在用的数；
//! * 求值只该有一份（`automation::value_at`），界面再写一套迟早对不上。
//!
//! 所以混音线程把「这一块真正生效的值」写成原子量，没生效就写 [`NO_VALUE`]，
//! 界面读不到值就退回手动值。
//!
//! 句柄按曲线 id 保管在 [`AutoReadback`] 里：混音器会因为结构变化整份重建，
//! 界面手里的 `Arc<AtomicU32>` 不能跟着失效（与电平表同一个理由）。加锁只发生
//! 在「重建混音器」与「界面取数」两条路径上，`mix` 里只碰原子量。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// 「这一块没有自动化接管」的哨兵。
///
/// 取 f32 的 quiet NaN 位模式：任何正常参数值都不会是 NaN，界面因此不必再带
/// 一个「有效」标志位，也不会把 0 dB 之类合法值误当成没有值。
pub(super) const NO_VALUE: u32 = 0x7fc0_0000;

/// 全部自动化曲线的回读句柄。
#[derive(Debug, Default)]
pub(crate) struct AutoReadback {
    lanes: Mutex<HashMap<u64, Arc<AtomicU32>>>,
}

impl AutoReadback {
    /// 重建混音器 / 曲线整份换掉之后调用：按曲线 id 取句柄，丢掉已经不在工程里的。
    ///
    /// 同一 id 必须拿回同一个 `Arc`，否则重建之后写进旧句柄的值界面再也读不到。
    pub(super) fn sync(&self, ids: &[u64]) -> Vec<Arc<AtomicU32>> {
        let mut lanes = self.lanes.lock().unwrap_or_else(|error| error.into_inner());
        lanes.retain(|id, _| ids.contains(id));
        ids.iter()
            .map(|id| {
                lanes
                    .entry(*id)
                    .or_insert_with(|| Arc::new(AtomicU32::new(NO_VALUE)))
                    .clone()
            })
            .collect()
    }

    /// 界面：读走这一刻的回放值。没在回放的曲线不出现在结果里。
    ///
    /// 读不清零：这是「当前状态」而不是增量，界面漏了几拍也不会丢读数。
    pub(crate) fn values(&self) -> Vec<(u64, f32)> {
        let lanes = self.lanes.lock().unwrap_or_else(|error| error.into_inner());
        let mut values: Vec<(u64, f32)> = lanes
            .iter()
            .filter_map(|(id, value)| {
                let value = f32::from_bits(value.load(Ordering::Relaxed));
                (!value.is_nan()).then_some((*id, value))
            })
            .collect();
        // 哈希表的顺序每次都可能不同，按 id 排一下：界面对不上号时好查。
        values.sort_by_key(|(id, _)| *id);
        values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_lane_keeps_the_same_handle() {
        let bank = AutoReadback::default();
        let first = bank.sync(&[7, 9]);
        let second = bank.sync(&[7]);
        assert_eq!(second.len(), 1);
        assert!(
            Arc::ptr_eq(&first[0], &second[0]),
            "同一 id 必须拿回同一个句柄，否则重建之后界面读不到值"
        );
    }

    #[test]
    fn reading_skips_lanes_that_are_not_playing() {
        let bank = AutoReadback::default();
        let handles = bank.sync(&[1, 2]);
        handles[0].store((-6.0f32).to_bits(), Ordering::Relaxed);
        // 第二句柄留着哨兵：这一块没有自动化接管它。
        assert_eq!(bank.values(), vec![(1, -6.0)]);
    }

    #[test]
    fn lanes_dropped_from_the_project_stop_showing_up() {
        let bank = AutoReadback::default();
        let handles = bank.sync(&[1, 2]);
        handles[0].store(0.0f32.to_bits(), Ordering::Relaxed);
        handles[1].store(3.0f32.to_bits(), Ordering::Relaxed);
        assert_eq!(bank.values().len(), 2);

        bank.sync(&[2]);
        assert_eq!(bank.values(), vec![(2, 3.0)], "删掉的曲线不该再读到值");
    }
}
