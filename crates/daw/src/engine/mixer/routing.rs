//! 路由与汇总：算求值顺序，把每条轨的信号按连接送到下游。
//!
//! 一条轨有两类出口：主路由（`Track::output`，`None` 就是主总线）与发送
//! （`Track::sends`，目标是另一条总线）。两者都只是「把缓冲加到目标缓冲上」，
//! 区别在补偿量：主路由与每条发送各算各的（见 [`super::pdc`] 的模块文档），
//! 所以有补偿量时先拷一份、推后、再相加，补偿量为 0 时直接就地相加。
//!
//! 求值顺序要覆盖三类边：主路由、发送、侧链（反向）。写在这里而不是混音
//! 总控里，是因为换顺序、加出口都只动这一处。

use crate::project::Project;

use super::mixdown::Mixer;
use super::track::TrackStream;

impl Mixer {
    /// 把 `from` 的缓冲乘上 `gain` 后加到 `to` 的缓冲上（父总线累加子轨）。
    ///
    /// 只给「不需要补偿」的连接走：补偿量为 0 时连拷贝都省掉，
    /// 全程零延迟的工程与旧实现逐样本一致。
    pub(super) fn accumulate(&mut self, from: usize, to: usize, gain: f32) {
        if from == to || gain == 0.0 {
            return;
        }
        let (source, destination) = if from < to {
            let (head, tail) = self.tracks.split_at_mut(to);
            (&head[from].buffer, &mut tail[0].buffer)
        } else {
            let (head, tail) = self.tracks.split_at_mut(from);
            (&tail[0].buffer, &mut head[to].buffer)
        };
        for (target, value) in destination.iter_mut().zip(source.iter()) {
            *target += value * gain;
        }
    }

    /// 把主路由送到下游：`None` 就是主总线出口。
    ///
    /// 有补偿量时先拷一份再推后，不能直接读轨道缓冲——同一个缓冲还要按
    /// 各自的补偿量发给几条发送支路。
    pub(super) fn route_main(&mut self, index: usize, out: &mut [f32]) {
        let target = self.destinations[index];
        if self.tracks[index].main_delay() == 0 {
            match target {
                Some(target) => self.accumulate(index, target, 1.0),
                None => {
                    let buffer = &self.tracks[index].buffer;
                    for (sample, value) in out.iter_mut().zip(buffer.iter()) {
                        *sample += value;
                    }
                }
            }
            return;
        }

        let Self {
            tracks,
            route_scratch,
            ..
        } = self;
        tracks[index].main_tap_into(1.0, route_scratch);
        match target {
            Some(target) => add_to_track(tracks, target, route_scratch),
            None => {
                for (sample, value) in out.iter_mut().zip(route_scratch.iter()) {
                    *sample += value;
                }
            }
        }
    }

    /// 把这一轨的当前缓冲按发送量送到各条支路的目标总线。
    ///
    /// `pre_fader` 决定取推子前还是推子后的信号：调用点在 `apply_fader`
    /// 前后各一次。目标总线的缓冲是累加器，因此同一目标有多条发送时
    /// 也只是多加几次，不会让目标总线重复处理。
    pub(super) fn route_sends(&mut self, from: usize, pre_fader: bool) {
        for tap in 0..self.tracks[from].sends.len() {
            if self.tracks[from].sends[tap].pre_fader != pre_fader {
                continue;
            }
            self.route_send(from, tap);
        }
    }

    /// 送一条发送：目标总线的缓冲是累加器，补偿量按这条支路自己的算。
    fn route_send(&mut self, from: usize, tap: usize) {
        let target = self.tracks[from].sends[tap].target;
        let gain = self.tracks[from].sends[tap].gain;
        if target == from || gain == 0.0 {
            return;
        }
        if self.tracks[from].send_delay(tap) == 0 {
            self.accumulate(from, target, gain);
            return;
        }

        let Self {
            tracks,
            route_scratch,
            ..
        } = self;
        tracks[from].send_tap_into(tap, gain, route_scratch);
        add_to_track(tracks, target, route_scratch);
    }
}

/// 把一段已经按补偿量推后的信号加到某条轨的缓冲上。
fn add_to_track(tracks: &mut [TrackStream], to: usize, source: &[f32]) {
    for (target, value) in tracks[to].buffer.iter_mut().zip(source.iter()) {
        *target += value;
    }
}

/// 算拓扑序与下游表。
///
/// 加载时已经校验过无环；这里仍留一条兜底：真拿到环就把剩下的轨按原顺序
/// 追加，宁可路由不准，也不要漏掉一条轨或者卡住混音线程。
pub(super) fn build_routing(project: &Project) -> (Vec<usize>, Vec<Option<usize>>) {
    let count = project.tracks.len();
    let index_of = |id: u64| project.tracks.iter().position(|item| item.id == id);
    let destinations: Vec<Option<usize>> = project
        .tracks
        .iter()
        .map(|track| track.output.and_then(index_of))
        .collect();

    // 拓扑序要覆盖两类边：主路由（子轨 → 总线）与发送（支路 → 辅助总线）。
    // 发送的目标也必须排在发送方之后，否则它的缓冲还没被填就先算完了。
    let outgoing: Vec<Vec<usize>> = project
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let mut targets: Vec<usize> = destinations[index].into_iter().collect();
            targets.extend(track.sends.iter().filter_map(|send| index_of(send.target)));
            targets
        })
        .collect();

    // 侧链是反向依赖：源必须先算完，用它的轨才能拿检测信号。
    // 方向写反了拓扑序会排成「先算用的人，再算源」，检测永远拿到上一块的数据。
    let mut outgoing = outgoing;
    for (index, track) in project.tracks.iter().enumerate() {
        for slot in &track.effects {
            if let Some(source) = slot.params.sidechain.and_then(index_of)
                && source != index
            {
                outgoing[source].push(index);
            }
        }
    }

    let mut indegree = vec![0usize; count];
    for targets in &outgoing {
        for &target in targets {
            indegree[target] += 1;
        }
    }

    let mut queue: std::collections::VecDeque<usize> =
        (0..count).filter(|index| indegree[*index] == 0).collect();
    let mut order = Vec::with_capacity(count);
    while let Some(node) = queue.pop_front() {
        order.push(node);
        for &target in &outgoing[node] {
            indegree[target] = indegree[target].saturating_sub(1);
            if indegree[target] == 0 {
                queue.push_back(target);
            }
        }
    }

    if order.len() < count {
        for index in 0..count {
            if !order.contains(&index) {
                order.push(index);
            }
        }
    }

    (order, destinations)
}
