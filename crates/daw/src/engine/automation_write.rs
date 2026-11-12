//! 自动化写入：混音线程按块采样参数值，UI 线程取走并并进曲线。
//!
//! 混音线程不能直接改 `Project`：曲线是 `Vec`，`mix` 里不允许分配，也不能为它
//! 等 UI 的锁。所以录制只做两件事——读一次当前值、往预分配的环形队列里
//! `try_push` 一条定长记录；合并、排序、撤销都留给 UI。
//!
//! 队列按「自动化轨 id」寻址，不用数组下标：删掉一条曲线之后下标会错位，
//! 录制点就会并到别人的曲线上。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ringbuf::traits::{Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use crate::time::Frames;

/// 队列容量。一条曲线每秒最多 2 个锚点，加上值变化，20 条曲线同时写也够撑
/// 两次界面刷新（80 ms）之间的量。
const CAPACITY: usize = 8_192;

/// 同时录制的曲线上限。超过就不再记录：宁可少录一条，也不在混音线程里扩容。
const MAX_TRACKED: usize = 64;

/// 值差小于这个就当没动。推子步进 0.5 dB、声像步进 0.01，远大于它。
const EPSILON: f32 = 1e-3;

/// 一条录制样本。`lane` 是自动化轨 id。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WritePoint {
    pub lane: u64,
    pub position: Frames,
    pub value: f32,
}

/// 一条正在录的曲线现在的样子。
#[derive(Clone, Copy)]
struct Tracked {
    lane: u64,
    value: f32,
    position: Frames,
}

/// 混音线程这一侧。
pub(super) struct Recorder {
    producer: HeapProd<WritePoint>,
    tracked: Vec<Tracked>,
    /// 值不变时也要落一个点的间隔：Write 模式手不动时，录制区间得靠它延伸。
    anchor: Frames,
    dropped: Arc<AtomicU64>,
}

/// 建一条录制通道：混音线程拿 [`Recorder`]，界面拿消费端与丢弃计数。
///
/// `anchor` 是「值不变时的落点间隔」，按工程帧算：`run.rs` 用半个工程采样率（0.5 s），
/// 手不动的时候也按它延伸录制区间。
pub(super) fn channel(anchor: Frames) -> (Recorder, HeapCons<WritePoint>, Arc<AtomicU64>) {
    let dropped = Arc::new(AtomicU64::new(0));
    let (producer, consumer) = HeapRb::new(CAPACITY).split();
    let recorder = Recorder {
        producer,
        tracked: Vec::with_capacity(MAX_TRACKED),
        anchor,
        dropped: dropped.clone(),
    };
    (recorder, consumer, dropped)
}

impl Recorder {
    /// 记一块的参数值。同值且没到锚点就跳过，避免一条直线录出几百个点。
    pub(super) fn record(&mut self, lane: u64, position: Frames, value: f32) {
        match self.tracked.iter_mut().find(|item| item.lane == lane) {
            Some(tracked) => {
                let moved = (tracked.value - value).abs() >= EPSILON;
                let anchor = position.saturating_sub(tracked.position) >= self.anchor;
                if !moved && !anchor {
                    return;
                }
                *tracked = Tracked {
                    lane,
                    value,
                    position,
                };
            }
            None => {
                if self.tracked.len() >= MAX_TRACKED {
                    return;
                }
                // 开录后的第一块一定要落点：它同时是录制区间的起点。
                self.tracked.push(Tracked {
                    lane,
                    value,
                    position,
                });
            }
        }
        self.push(lane, position, value);
    }

    /// 收笔：在当前位置补一个点，录制区间才有明确的终点。
    ///
    /// 不补的话，手一直不动时区间终点停在最后一个值变化处，后面那段旧曲线
    /// 会原样留着——写模式就成了「只改了前半段」。
    pub(super) fn finish(&mut self, lane: u64, position: Frames) {
        let Some(index) = self.tracked.iter().position(|item| item.lane == lane) else {
            return;
        };
        let tracked = self.tracked.remove(index);
        if position > tracked.position {
            self.push(lane, position, tracked.value);
        }
    }

    fn push(&mut self, lane: u64, position: Frames, value: f32) {
        if self
            .producer
            .try_push(WritePoint {
                lane,
                position,
                value,
            })
            .is_err()
        {
            // 满了就丢最新的并计数：界面下一拍取走之后自然接上，不会卡住混音线程。
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringbuf::traits::Consumer;

    /// 锚点间隔 100 帧，测试里用得上。
    fn channel_with(capacity: usize) -> (Recorder, HeapCons<WritePoint>, Arc<AtomicU64>) {
        let dropped = Arc::new(AtomicU64::new(0));
        let (producer, consumer) = HeapRb::new(capacity).split();
        let recorder = Recorder {
            producer,
            tracked: Vec::with_capacity(MAX_TRACKED),
            anchor: 100,
            dropped: dropped.clone(),
        };
        (recorder, consumer, dropped)
    }

    fn drain(consumer: &mut HeapCons<WritePoint>) -> Vec<WritePoint> {
        let mut points = Vec::new();
        while let Some(point) = consumer.try_pop() {
            points.push(point);
        }
        points
    }

    #[test]
    fn the_first_block_always_lands_a_point() {
        let (mut recorder, mut consumer, _) = channel_with(16);
        recorder.record(7, 0, -6.0);

        let points = drain(&mut consumer);
        assert_eq!(
            points,
            vec![WritePoint {
                lane: 7,
                position: 0,
                value: -6.0
            }]
        );
    }

    #[test]
    fn an_unchanged_value_is_not_recorded_again() {
        let (mut recorder, mut consumer, _) = channel_with(16);
        recorder.record(7, 0, -6.0);
        recorder.record(7, 50, -6.0);
        recorder.record(7, 99, -6.0);

        assert_eq!(drain(&mut consumer).len(), 1, "同值不该每块都记一条");
    }

    #[test]
    fn a_moved_value_is_recorded_immediately() {
        let (mut recorder, mut consumer, _) = channel_with(16);
        recorder.record(7, 0, -6.0);
        recorder.record(7, 10, -9.0);

        let points = drain(&mut consumer);
        assert_eq!(points.len(), 2);
        assert_eq!(points[1].value, -9.0);
        assert_eq!(points[1].position, 10);
    }

    #[test]
    fn a_flat_span_still_gets_anchors() {
        let (mut recorder, mut consumer, _) = channel_with(16);
        recorder.record(7, 0, -6.0);
        recorder.record(7, 99, -6.0);
        recorder.record(7, 100, -6.0);

        let points = drain(&mut consumer);
        assert_eq!(points.len(), 2, "到了锚点间隔必须落点");
        assert_eq!(points[1].position, 100);
    }

    #[test]
    fn finishing_extends_the_span_to_the_end() {
        let (mut recorder, mut consumer, _) = channel_with(16);
        recorder.record(7, 0, -6.0);
        recorder.record(7, 30, -6.0);
        recorder.finish(7, 200);

        let points = drain(&mut consumer);
        assert_eq!(points.len(), 2, "收笔只补一个终点");
        assert_eq!(points[1].position, 200);
        assert_eq!(points[1].value, -6.0);
    }

    #[test]
    fn finishing_an_untracked_lane_does_nothing() {
        let (mut recorder, mut consumer, _) = channel_with(16);
        recorder.finish(7, 200);
        assert!(drain(&mut consumer).is_empty());
    }

    #[test]
    fn a_full_queue_drops_points_without_blocking() {
        let (mut recorder, mut consumer, dropped) = channel_with(2);
        for step in 0..5 {
            recorder.record(7, step * 10, -6.0 - step as f32);
        }

        assert_eq!(drain(&mut consumer).len(), 2, "队列只放得下两条");
        assert_eq!(
            dropped.load(Ordering::Relaxed),
            3,
            "丢弃要计数，不能悄悄吞掉"
        );
    }
}
