//! 装载与寿命：切歌、刷新元数据、无缝换轨、标记就绪 / 播完，还有给界面看的快照。
//!
//! 这一组都会动「当前是哪首、到哪一步了」那几个槽，和传输控制分开读起来更清楚。

use std::sync::atomic::Ordering;

use crate::decode::Backend;
use crate::loudness::Reading;
use crate::meta::TrackMeta;

use super::{PlaybackState, Shared, Snapshot};

impl Shared {
    pub fn snapshot(&self) -> Snapshot {
        let failed = self.failed.lock().ok().and_then(|slot| slot.clone());
        let track = self.track.lock().ok().and_then(|slot| slot.clone());
        let backend = self.backend.lock().ok().and_then(|slot| *slot);

        let state = if failed.is_some() {
            PlaybackState::Failed
        } else if track.is_none() {
            PlaybackState::Idle
        } else if self.loading.load(Ordering::Relaxed) {
            PlaybackState::Loading
        } else if self.ended.load(Ordering::Relaxed) {
            PlaybackState::Ended
        } else if self.paused.load(Ordering::Relaxed) {
            PlaybackState::Paused
        } else if self.state() == 0 {
            PlaybackState::Idle
        } else {
            PlaybackState::Playing
        };

        let duration = self.duration_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let position = self.position_seconds();

        Snapshot {
            state,
            position: position.min(if duration > 0.0 { duration } else { position }),
            duration,
            volume: self.volume(),
            backend,
            error: failed,
            track,
            finished_serial: self.finished_serial.load(Ordering::Relaxed),
            device: self.device_name(),
            queue_index: self.queue_index(),
            mode: self.mode(),
            loudness: self.loudness(),
        }
    }

    // —— 解码线程用的写入 ——

    pub(crate) fn begin_load(&self, track: std::sync::Arc<TrackMeta>) {
        // 标签探测是异步的，可能比这条 Load 命令先到（小文件、刚启动时很常见）。
        // 那次 refresh_track 会因为还没有「当前曲目」而被丢掉，这里把它捡回来。
        let track = self
            .probed
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .filter(|probed| probed.path == track.path)
            .unwrap_or(track);
        self.clear_error();
        // A/B 点属于具体某一首：换曲之后旧区间只会把新歌切成奇怪的一段。
        self.set_ab_loop(None);
        self.active.store(false, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);
        self.ended.store(false, Ordering::Relaxed);
        self.loading.store(true, Ordering::Relaxed);
        self.set_state(1);
        if let Ok(mut slot) = self.track.lock() {
            *slot = Some(track.clone());
        }
        if let Ok(mut slot) = self.backend.lock() {
            *slot = None;
        }
        self.set_replay_gain(&track);
        self.duration_ms.store(
            track.duration.map(|d| d.as_millis() as u64).unwrap_or(0),
            Ordering::Relaxed,
        );
        self.baseline_ms.store(0, Ordering::Relaxed);
        self.position_ms.store(0, Ordering::Relaxed);
        self.seek_remainder_ns.store(0, Ordering::Relaxed);
        self.seek_epoch.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut viz) = self.viz.lock() {
            viz.clear();
        }
        self.publish_meter(Reading::SILENT);
    }

    /// 标签探测完成：把真实元数据补进「当前正在播的这首」。
    ///
    /// 列表为了能立刻开播，先塞的是占位曲目（没有标题、没有时长）。探测回来
    /// 只更新列表是不够的：引擎里存的还是占位曲目，快照的时长就是 0，进度条
    /// 没有比例、总时长显示 0:00。这里顺手把时长也补上。
    pub(crate) fn refresh_track(&self, track: std::sync::Arc<TrackMeta>) {
        // 先记下来：即使当前还没装载这首，后面的 begin_load 也能补上时长。
        if let Ok(mut slot) = self.probed.lock() {
            *slot = Some(track.clone());
        }

        let matches_current = self
            .track
            .lock()
            .map(|mut slot| {
                let matches = slot
                    .as_ref()
                    .map(|current| current.path == track.path)
                    .unwrap_or(false);
                if matches {
                    *slot = Some(track.clone());
                }
                matches
            })
            .unwrap_or(false);
        if !matches_current {
            return;
        }

        if let Some(duration) = track.duration {
            self.duration_ms
                .store(duration.as_millis() as u64, Ordering::Relaxed);
        }
    }

    /// 队列内部接歌：换曲目、归零进度，但**不**进入 Loading。
    ///
    /// `begin_load` 会把 `loading` 置真，而 `should_render` 据此让回调静音——
    /// 那就是用户听到的两首之间的空隙。接歌时缓冲里还压着上一首的尾巴，
    /// 这条路径只换「接下来往缓冲里写什么」，不该让输出停一下。
    pub(crate) fn begin_seamless_load(&self, track: std::sync::Arc<TrackMeta>) {
        self.clear_error();
        self.set_ab_loop(None);
        self.ended.store(false, Ordering::Relaxed);
        self.set_state(1);
        if let Ok(mut slot) = self.track.lock() {
            *slot = Some(track.clone());
        }
        if let Ok(mut slot) = self.backend.lock() {
            *slot = None;
        }
        self.set_replay_gain(&track);
        self.duration_ms.store(
            track.duration.map(|d| d.as_millis() as u64).unwrap_or(0),
            Ordering::Relaxed,
        );
        self.baseline_ms.store(0, Ordering::Relaxed);
        self.position_ms.store(0, Ordering::Relaxed);
        self.seek_remainder_ns.store(0, Ordering::Relaxed);
        self.seek_epoch.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut viz) = self.viz.lock() {
            viz.clear();
        }
        self.publish_meter(Reading::SILENT);
    }

    pub(crate) fn mark_ready(&self, backend: Backend, duration_ms: u64) {
        self.loading.store(false, Ordering::Relaxed);
        self.active.store(true, Ordering::Relaxed);
        self.set_state(1);
        if let Ok(mut slot) = self.backend.lock() {
            *slot = Some(backend);
        }
        if duration_ms > 0 {
            self.duration_ms.store(duration_ms, Ordering::Relaxed);
        }
    }

    pub(crate) fn mark_finished(&self) {
        if self.ended.swap(true, Ordering::Relaxed) {
            return;
        }
        self.finished_serial.fetch_add(1, Ordering::Relaxed);
    }
}
