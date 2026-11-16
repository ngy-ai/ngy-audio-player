//! 轨道的增删、路由与「这一块哪些轨出声」。
//!
//! 路由校验（环、深度）在 `validate` 里，这里只做编辑时的挡板：`set_track_output`
//! 先把非法目标挡住，再跑一次深度检查，失败就把改动回滚——用户不能点出一个坏工程，
//! 再存盘把错误固化下来。

use super::Project;
use crate::project::{Track, TrackKind};

impl Project {
    pub fn add_track(&mut self, name: impl Into<String>) -> u64 {
        let id = self.take_id();
        self.tracks.push(Track::new(id, name, TrackKind::Audio));
        id
    }

    /// 加一条总线轨（编组 / 辅助）。它不持有片段，只汇总子轨。
    pub fn add_bus(&mut self, name: impl Into<String>) -> u64 {
        let id = self.take_id();
        self.tracks.push(Track::new(id, name, TrackKind::Bus));
        id
    }

    pub fn track(&self, track_id: u64) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == track_id)
    }

    pub fn track_mut(&mut self, track_id: u64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|track| track.id == track_id)
    }

    /// 改一条轨的输出目标。编辑时就要挡掉成环与过深的嵌套：
    /// 只在加载时校验的话，用户能点出一个坏工程，再存盘就固化下来了。
    pub fn set_track_output(&mut self, track_id: u64, output: Option<u64>) -> Result<(), String> {
        let Some(track) = self.track(track_id) else {
            return Err(format!("轨道 {track_id} 不存在"));
        };
        let name = track.name.clone();

        if let Some(target) = output {
            if target == track_id {
                return Err(format!("「{name}」不能输出到自己"));
            }
            let Some(bus) = self.track(target) else {
                return Err(format!("目标轨道 {target} 不存在"));
            };
            if !bus.is_bus() {
                return Err(format!("「{}」不是总线轨，不能作为输出目标", bus.name));
            }
            // 从目标往下游走，碰到自己就是要成环。
            let mut cursor = Some(target);
            while let Some(id) = cursor {
                if id == track_id {
                    return Err(format!("这条连接会绕回来：「{name}」的输出链上出现了自己"));
                }
                cursor = self.track(id).and_then(|next| next.output);
            }
        }

        let previous = track.output;
        if let Some(track) = self.track_mut(track_id) {
            track.output = output;
        }
        if let Err(error) = self.check_depths() {
            if let Some(track) = self.track_mut(track_id) {
                track.output = previous;
            }
            return Err(error);
        }
        Ok(())
    }

    /// 这一块哪些轨应当出声。
    ///
    /// 独奏沿路由双向传播：独奏子轨要带上它经过的总线（否则子轨独奏后一路
    /// 被静音的总线掐掉），独奏总线要带上它的全部子轨。静音永远优先。
    pub fn audible(&self) -> Vec<bool> {
        let count = self.tracks.len();
        if !self.any_solo() {
            return self.tracks.iter().map(|track| !track.mute).collect();
        }

        let mut marked = vec![false; count];
        let output_index = |id: u64| self.tracks.iter().position(|track| track.id == id);

        // 独奏轨以及它的下游（总线、发送过去的辅助总线）都算出声。
        for (index, track) in self.tracks.iter().enumerate() {
            if !track.solo {
                continue;
            }
            // 用待处理栈而不是单链游标：发送是第二条边，走岔路时不能漏。
            let mut pending = vec![index];
            while let Some(node) = pending.pop() {
                // 走到已经标过的点就停：既能提前收工，也防住意外成环时死循环。
                if marked[node] {
                    continue;
                }
                marked[node] = true;
                if let Some(next) = self.tracks[node].output.and_then(output_index) {
                    pending.push(next);
                }
                for send in &self.tracks[node].sends {
                    if let Some(target) = output_index(send.target) {
                        pending.push(target);
                    }
                }
            }
        }

        // 被独奏的总线，它上游的所有轨也跟着出声。
        for (index, track) in self.tracks.iter().enumerate() {
            if !track.solo || !track.is_bus() {
                continue;
            }
            for (candidate, track) in self.tracks.iter().enumerate() {
                let mut cursor = track.output.and_then(output_index);
                while let Some(node) = cursor {
                    if node == index {
                        marked[candidate] = true;
                        break;
                    }
                    cursor = self.tracks[node].output.and_then(output_index);
                }
            }
        }

        self.tracks
            .iter()
            .enumerate()
            .map(|(index, track)| !track.mute && marked[index])
            .collect()
    }

    /// 只要有轨被独奏，其余轨都要静音。
    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|track| track.solo)
    }
}
