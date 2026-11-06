//! 延迟补偿（PDC）：长链先算完，短链在后面排队等着，最后再一起到齐。
//!
//! 只有音频轨拿延迟线。总线轨的信号全部来自子轨，子轨的补偿量已经把整条
//! 下游链（含总线的插入链）算进去了；再给总线补一次就成了补两遍，反而把
//! 它自己和子轨拉开。
//!
//! 发送支路不单独补偿：它和主路径汇到同一条总线上，共用本轨的补偿量。
//! 真正的多路径补偿要按支路各排一条延迟线，等 M1-9 有了自报延迟的插件再补。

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

/// 每条轨的补偿量，以及最终要后移的总帧数。
///
/// 路径延迟 = 本轨插入链 + 输出总线链（可级联）+ 主链；补偿量是
/// `max - 本轨路径`，总线轨恒为 0（原因见模块文档）。
pub(super) fn plan(project: &Project, destinations: &[Option<usize>]) -> (Vec<usize>, usize) {
    let chain: Vec<usize> = (0..project.tracks.len())
        .map(|index| chain_latency(project, destinations, index))
        .collect();
    let max = (0..project.tracks.len())
        .filter(|index| !project.tracks[*index].is_bus())
        .map(|index| chain[index])
        .max()
        .unwrap_or(0);
    let delays = (0..project.tracks.len())
        .map(|index| {
            if project.tracks[index].is_bus() {
                0
            } else {
                max - chain[index]
            }
        })
        .collect();
    (delays, max)
}

/// 一条轨到主总线的路径延迟。总线链按拓扑顺序级联累加。
fn chain_latency(project: &Project, destinations: &[Option<usize>], index: usize) -> usize {
    let mut total = slots_latency(&project.tracks[index].effects);
    let mut current = destinations[index];
    // 加载时已经校验过无环；这里再兜一层，别让手改的工程把混音线程挂住。
    for _ in 0..project.tracks.len() {
        let Some(next) = current else {
            break;
        };
        total += slots_latency(&project.tracks[next].effects);
        current = destinations[next];
    }
    total + slots_latency(&project.master.effects)
}

/// 一条插入链的延迟。旁通的槽整段直通，不算延迟。
fn slots_latency(slots: &[EffectSlot]) -> usize {
    slots
        .iter()
        .filter(|slot| slot.enabled)
        .map(|slot| slot.latency_frames as usize)
        .sum()
}
