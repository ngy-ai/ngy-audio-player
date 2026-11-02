//! 播放队列：曲目序列 + 播放顺序 + 游标。
//!
//! `items` 是用户看到的顺序，`order` 是播放顺序。随机播放**不是**「每次随机挑
//! 下一首」，而是先算好一个打乱序列 —— 只有这样「上一首」才有定义。

use crate::state::{QueueMode, Repeat};

use super::{Track, same_track};

pub(super) struct Queue {
    items: Vec<Track>,
    order: Vec<usize>,
    /// `order` 里的位置。等于 `order.len()` 表示「当前这首已被移出队列」。
    cursor: usize,
    pub(super) mode: QueueMode,
    seed: u64,
}

impl Queue {
    pub(super) fn new() -> Self {
        Self {
            items: Vec::new(),
            order: Vec::new(),
            cursor: 0,
            mode: QueueMode::default(),
            seed: seed_now(),
        }
    }

    pub(super) fn current(&self) -> Option<Track> {
        self.order
            .get(self.cursor)
            .and_then(|index| self.items.get(*index))
            .cloned()
    }

    pub(super) fn current_index(&self) -> Option<usize> {
        self.order.get(self.cursor).copied()
    }

    pub(super) fn set_items(&mut self, items: Vec<Track>, keep: Option<Track>) {
        self.items = items;
        self.rebuild(keep.as_ref());
    }

    /// 重建播放顺序。`keep` 是想保持在当前位置的那首。
    fn rebuild(&mut self, keep: Option<&Track>) {
        let keep_index =
            keep.and_then(|track| self.items.iter().position(|item| same_track(item, track)));

        let mut order: Vec<usize> = (0..self.items.len()).collect();
        if self.mode.shuffle {
            // 已经播过的部分保持原顺序：切到随机之后「上一首」仍然能往回走。
            let mut head: Vec<usize> = Vec::new();
            for index in self.order.iter().take(self.cursor + 1) {
                if *index < self.items.len() && !head.contains(index) {
                    head.push(*index);
                }
            }
            let rest: Vec<usize> = order
                .iter()
                .copied()
                .filter(|index| !head.contains(index))
                .collect();
            self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            head.extend(shuffle_order(&rest, self.seed));
            order = head;
        }
        self.order = order;

        self.cursor = match keep {
            // 想保留的那首被删掉了：游标停到队尾之外，这一首播完就收工。
            Some(_) if keep_index.is_none() => self.order.len(),
            Some(_) => keep_index
                .and_then(|index| self.order.iter().position(|item| *item == index))
                .unwrap_or(0),
            None => 0,
        };
    }

    pub(super) fn jump_to(&mut self, index: usize) {
        if let Some(position) = self.order.iter().position(|item| *item == index) {
            self.cursor = position;
        }
    }

    /// 手动上/下一首：到两端会绕回另一端。
    pub(super) fn step_wrapping(&mut self, delta: isize) -> Option<Track> {
        if self.order.is_empty() {
            return None;
        }
        let len = self.order.len() as isize;
        let cursor = self.cursor.min(len as usize) as isize;
        self.cursor = (cursor + delta).rem_euclid(len) as usize;
        self.current()
    }

    /// 一首播完之后该接什么。`None` 表示整条队列播完了。
    pub(super) fn advance_auto(&mut self) -> Option<Track> {
        if self.order.is_empty() {
            return None;
        }
        if self.mode.repeat == Repeat::One {
            return self.current();
        }
        if self.cursor + 1 < self.order.len() {
            self.cursor += 1;
            return self.current();
        }
        if self.mode.repeat != Repeat::All {
            return None;
        }
        if self.mode.shuffle {
            // 一轮放完重新洗牌，而不是绕回同一个顺序。
            self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            self.order = shuffle_order(&(0..self.items.len()).collect::<Vec<_>>(), self.seed);
            self.cursor = 0;
        } else {
            self.cursor = 0;
        }
        self.current()
    }

    pub(super) fn set_mode(&mut self, mode: QueueMode) {
        let order_changed = mode.shuffle != self.mode.shuffle;
        self.mode = mode;
        if order_changed {
            let current = self.current();
            self.rebuild(current.as_ref());
        }
    }
}

/// xorshift64*：洗牌用。不引依赖，也不追求密码学强度。
fn shuffle_order(indices: &[usize], seed: u64) -> Vec<usize> {
    let mut order = indices.to_vec();
    let mut state = seed | 1;
    for index in (1..order.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let swap = (state % (index as u64 + 1)) as usize;
        order.swap(index, swap);
    }
    order
}

fn seed_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15)
        | 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::TrackMeta;
    use std::path::Path;
    use std::sync::Arc;

    fn track(name: &str) -> Track {
        Arc::new(TrackMeta::placeholder(Path::new(name)))
    }

    fn queue_of(names: &[&str]) -> Queue {
        let mut queue = Queue::new();
        queue.set_items(names.iter().map(|name| track(name)).collect(), None);
        queue
    }

    #[test]
    fn sequential_stops_at_the_end() {
        let mut queue = queue_of(&["a", "b"]);
        assert_eq!(queue.current().unwrap().title, "a");
        assert_eq!(queue.advance_auto().unwrap().title, "b");
        assert!(queue.advance_auto().is_none());
    }

    #[test]
    fn repeat_all_wraps_to_the_first() {
        let mut queue = queue_of(&["a", "b"]);
        queue.set_mode(QueueMode {
            repeat: Repeat::All,
            shuffle: false,
        });
        assert_eq!(queue.advance_auto().unwrap().title, "b");
        assert_eq!(queue.advance_auto().unwrap().title, "a");
    }

    #[test]
    fn repeat_one_keeps_the_same_track() {
        let mut queue = queue_of(&["a", "b"]);
        queue.set_mode(QueueMode {
            repeat: Repeat::One,
            shuffle: false,
        });
        assert_eq!(queue.advance_auto().unwrap().title, "a");
        assert_eq!(queue.advance_auto().unwrap().title, "a");
    }

    #[test]
    fn shuffle_plays_every_track_exactly_once() {
        let mut queue = queue_of(&["a", "b", "c", "d", "e"]);
        queue.set_mode(QueueMode {
            repeat: Repeat::Off,
            shuffle: true,
        });
        let mut played = vec![queue.current().unwrap().title.clone()];
        while let Some(track) = queue.advance_auto() {
            played.push(track.title.clone());
        }
        played.sort();
        assert_eq!(played, vec!["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn previous_walks_back_through_shuffled_history() {
        let mut queue = queue_of(&["a", "b", "c", "d"]);
        queue.set_mode(QueueMode {
            repeat: Repeat::All,
            shuffle: true,
        });
        let first = queue.current().unwrap().title.clone();
        let second = queue.advance_auto().unwrap().title.clone();
        assert_eq!(queue.step_wrapping(-1).unwrap().title, first);
        assert_eq!(queue.step_wrapping(1).unwrap().title, second);
    }

    #[test]
    fn removing_the_current_track_stops_after_it_finishes() {
        let mut queue = queue_of(&["a", "b", "c"]);
        queue.advance_auto();
        let current = queue.current().unwrap();
        queue.set_items(vec![track("a"), track("c")], Some(current));
        assert!(
            queue.current().is_none(),
            "当前这首被删掉之后不该自动跳到别的曲目"
        );
        assert!(queue.advance_auto().is_none());
    }

    #[test]
    fn syncing_the_list_keeps_playing_the_same_track() {
        let mut queue = queue_of(&["a", "b", "c"]);
        queue.advance_auto();
        let current = queue.current().unwrap();
        queue.set_items(
            vec![track("a"), track("b"), track("c"), track("d")],
            Some(current),
        );
        assert_eq!(queue.current().unwrap().title, "b");
        assert_eq!(queue.advance_auto().unwrap().title, "c");
    }
}
