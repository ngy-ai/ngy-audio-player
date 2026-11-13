//! 延迟补偿（PDC）：按**连接**各排一条延迟线，把短路径补齐到同一条时间线。
//!
//! 补偿按连接算，不按轨算：一条轨的主路由和它的各条发送是并行支路，目标总线
//! 上的插入链长短不一，用同一个补偿量只对得齐其中一条。旧实现把补偿量加在
//! 轨道缓冲上（主路径与发送共用），于是发送到「比主路由更长的辅助总线」会迟到，
//! 到「更短的」会早到。改成按连接之后，两种都能对上。
//!
//! 算法：按拓扑序求每个求和点的到达时刻。音频轨的入口恒为 0（素材本身就在
//! 那儿），总线的入口取所有入口里最晚的那个；一条连接的补偿量 = 目标入口时刻
//! − 本轨出口时刻（出口 = 本轨入口 + 本轨插入链延迟）。这样所有信号在同一个
//! 帧上到齐，主总线的插入链在汇总之后跑，总延迟还要再加上它。
//!
//! 离线渲染按 `Plan::total` 先空跑一段（`render/writer.rs`），实时路径听这份
//! 固定延迟；两者用的是同一份规划，不会出现「导出的对齐、听到的没对齐」。

use crate::project::{EffectSlot, Project};

/// 一条补偿延迟线。按帧数预分配，`process` 里不分配、不加锁。
///
/// `frames` 为 0 时缓冲是空的，`process` 直接返回：内置效果全是 0 延迟，
/// 绝大多数工程不为这套机制付任何代价。
pub(super) struct DelayLine {
    buffer: Vec<f32>,
    frames: usize,
    head: usize,
}

impl DelayLine {
    pub(super) fn new(frames: usize) -> Self {
        Self {
            buffer: vec![0.0; frames * 2],
            frames,
            head: 0,
        }
    }

    pub(super) fn frames(&self) -> usize {
        self.frames
    }

    /// 逐帧「先取旧的、再写新的」，等价于把信号整体推后 `frames` 帧。
    pub(super) fn process(&mut self, buffer: &mut [f32]) {
        if self.frames == 0 {
            return;
        }
        for frame in buffer.chunks_exact_mut(2) {
            let base = self.head * 2;
            let left = self.buffer[base];
            let right = self.buffer[base + 1];
            self.buffer[base] = frame[0];
            self.buffer[base + 1] = frame[1];
            frame[0] = left;
            frame[1] = right;
            self.head += 1;
            if self.head == self.frames {
                self.head = 0;
            }
        }
    }
}

/// 一次规划的结果：每条连接该推后多少帧，以及整条混音的固定延迟。
pub(super) struct Plan {
    /// 每条轨主路由的补偿量，按工程轨下标。
    pub(super) main: Vec<usize>,
    /// 每条轨各条发送的补偿量，与工程里的 `sends` 同序。
    pub(super) sends: Vec<Vec<usize>>,
    /// 全部路径里最长的那条（含主链）。离线渲染要按它先空跑一段。
    pub(super) total: usize,
}

/// 排一次补偿：`order` 是 `build_routing` 给出的拓扑序，`destinations` 是主路由。
pub(super) fn plan(project: &Project, order: &[usize], destinations: &[Option<usize>]) -> Plan {
    let count = project.tracks.len();
    let index_of = |id: u64| project.tracks.iter().position(|item| item.id == id);
    let slots: Vec<usize> = project
        .tracks
        .iter()
        .map(|track| slots_latency(&track.effects))
        .collect();

    // 求和点的到达时刻。音频轨恒为 0，总线取所有入口里最晚的那个；
    // 拓扑序保证轮到总线时它的入口都算完了。
    let mut arrivals = vec![0usize; count];
    for &index in order {
        let Some(&latency) = slots.get(index) else {
            continue;
        };
        let tap = arrivals[index] + latency;
        if let Some(Some(target)) = destinations.get(index)
            && let Some(slot) = arrivals.get_mut(*target)
        {
            *slot = (*slot).max(tap);
        }
        for send in &project.tracks[index].sends {
            if let Some(target) = index_of(send.target).and_then(|target| arrivals.get_mut(target))
            {
                *target = (*target).max(tap);
            }
        }
    }

    // 主总线出口：所有直连主总线的轨都在这里汇合，最晚的那条决定整条混音的延迟。
    let out_time = (0..count)
        .filter(|index| destinations[*index].is_none())
        .map(|index| arrivals[index] + slots[index])
        .max()
        .unwrap_or(0);
    let total = out_time + slots_latency(&project.master.effects);

    let main = (0..count)
        .map(|index| {
            let tap = arrivals[index] + slots[index];
            let target = destinations[index].map_or(out_time, |target| arrivals[target]);
            target.saturating_sub(tap)
        })
        .collect();
    let sends = project
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let tap = arrivals[index] + slots[index];
            track
                .sends
                .iter()
                .map(|send| {
                    index_of(send.target).map_or(0, |target| arrivals[target].saturating_sub(tap))
                })
                .collect()
        })
        .collect();

    Plan { main, sends, total }
}

/// 一条插入链的延迟。旁通的槽整段直通，不算延迟。
fn slots_latency(slots: &[EffectSlot]) -> usize {
    slots
        .iter()
        .filter(|slot| slot.enabled)
        .map(|slot| slot.latency_frames as usize)
        .sum()
}
