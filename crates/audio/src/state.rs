//! 播放引擎与 UI 之间唯一的共享面：全是原子量 / 短锁，音频回调里不加阻塞锁。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use crate::decode::Backend;
use crate::dsp::FxParams;
use crate::loudness::Reading;
use crate::meta::TrackMeta;

/// 队列播到末尾之后怎么办。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    /// 播完最后一首就停。
    #[default]
    Off,
    /// 回到队列开头继续。
    All,
    /// 同一首反复播。
    One,
}

impl Repeat {
    fn code(self) -> u8 {
        match self {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            1 => Repeat::All,
            2 => Repeat::One,
            _ => Repeat::Off,
        }
    }
}

/// 队列的播放方式。随机是一个开关而不是第四种循环：随机 × 循环才有完整语义。
///
/// 界面上把它们合成了一个四态按钮（随机 / 列表循环 / 单曲循环 / 顺序播放），
/// 但引擎这一层保持两维 —— 以后要做「随机 + 单曲循环」也不用改引擎。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueMode {
    pub repeat: Repeat,
    pub shuffle: bool,
}

/// UI 侧看到的状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    /// 没有加载任何曲子。
    Idle,
    /// 正在打开解码器 / 读文件头。
    Loading,
    Playing,
    Paused,
    /// 播到了末尾（或解码流结束）。
    Ended,
    Failed,
}

impl PlaybackState {
    pub fn is_active(self) -> bool {
        matches!(self, PlaybackState::Playing | PlaybackState::Paused)
    }
}

/// 一次快照：UI 每帧读这个，不直接碰引擎内部。
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub state: PlaybackState,
    /// 已播放秒数。
    pub position: f64,
    /// 总时长；未知时为 0。
    pub duration: f64,
    /// 0..1。
    pub volume: f32,
    pub backend: Option<Backend>,
    pub error: Option<String>,
    pub track: Option<std::sync::Arc<TrackMeta>>,
    /// 整条队列播完的序号。队列里还有下一首时引擎会自己接上，不会加这个数。
    pub finished_serial: u64,
    pub device: String,
    /// 当前曲目在队列里的下标（队列的原始顺序，不是播放顺序）。
    pub queue_index: Option<usize>,
    pub mode: QueueMode,
    /// 响度表读数。没在播时各字段是 -inf。
    pub loudness: Reading,
}

pub struct Shared {
    pub active: AtomicBool,
    pub paused: AtomicBool,
    pub ended: AtomicBool,
    pub loading: AtomicBool,
    pub failed: Mutex<Option<String>>,
    /// 输出流错误与解码错误分开：前者由 UI 重建设备，不应把曲目标成解码失败。
    output_error: Mutex<Option<String>>,
    pub track: Mutex<Option<std::sync::Arc<TrackMeta>>>,
    pub backend: Mutex<Option<Backend>>,
    /// 最近一次标签探测结果。探测在后台线程跑，可能比 `Load` 命令先完成；
    /// 先记下来，等真正装载同一路径时再补，避免时长永远停在 0。
    probed: Mutex<Option<std::sync::Arc<TrackMeta>>>,

    /// seek 后的新原点（毫秒）。与 `seek_epoch` 配合，让音频回调知道该清零计数。
    pub baseline_ms: AtomicU64,
    pub seek_epoch: AtomicU64,
    pub position_ms: AtomicU64,
    /// 最近一次 seek 里不足 1 毫秒的余数（纳秒）。
    ///
    /// `position_ms` 只有毫秒精度，48 kHz 下一毫秒就是 48 帧；DAW 点标记定位
    /// 到任意帧时，这点余数丢不得。时钟照旧由回调按毫秒推进，余数只在读秒时补上。
    seek_remainder_ns: AtomicU64,
    pub duration_ms: AtomicU64,
    /// DAW 选区循环（毫秒）。写入只在混音线程，回调用 epoch 避免读到半截区间。
    loop_epoch: AtomicU64,
    loop_start_ms: AtomicU64,
    loop_end_ms: AtomicU64,
    /// A/B 重复区间（毫秒）。播放器专用：解码线程每轮读一次，越过 B 就从 A 重来。
    /// `start >= end` 表示没开启，读写同样用 epoch 卡半截区间。
    ab_epoch: AtomicU64,
    ab_start_ms: AtomicU64,
    ab_end_ms: AtomicU64,
    /// 音量，存的是 f32 的位模式。
    pub volume_bits: AtomicU32,
    /// 播放速度（1.0 = 原速），f32 位模式。位置时钟按它缩放。
    speed_bits: AtomicU32,
    /// 曲目播完的序号。
    pub finished_serial: AtomicU64,
    /// 当前曲目在队列里的下标；`u64::MAX` 表示没有。
    queue_index: AtomicU64,
    /// 循环方式，见 `Repeat::code`。
    repeat: AtomicU8,
    shuffle: AtomicBool,
    /// 要求音频回调把队列里剩下的旧数据丢掉（seek / 切歌时用）。
    pub flush: AtomicBool,
    /// 短淡化请求：混音线程写序号，设备回调读到后做一次 5 ms 淡出 + 淡入。
    /// `short_fade_done` 由回调在淡出、倒掉旧缓冲之后推到同一序号。
    short_fade_epoch: AtomicU64,
    short_fade_done: AtomicU64,
    /// 淡出结束时的播放头（毫秒），混音线程据此把解码游标对齐到切换点。
    short_fade_boundary_ms: AtomicU64,

    /// 设备采样率 / 声道数。开流之后才知道，所以是原子量。
    pub rate: AtomicU32,
    pub out_channels: AtomicU16,

    /// 最近一段单声道样本，给频谱图用。音频线程只 `try_lock`，绝不在这里等。
    pub viz: Mutex<Vec<f32>>,
    /// 响度表读数（f32 位模式）。音频线程每 100 ms 写一次，UI 每帧读。
    momentary_lufs: AtomicU32,
    short_term_lufs: AtomicU32,
    integrated_lufs: AtomicU32,
    peak_dbfs: AtomicU32,
    true_peak_dbtp: AtomicU32,
    /// ReplayGain 的线性增益（f32 位模式）。换曲目时由解码线程写入。
    replay_factor: AtomicU32,
    /// 用户是否启用重放增益。
    replay_enabled: AtomicBool,
    /// 效果链参数：UI 写、音频回调读，全是原子量。
    pub fx: FxParams,
    /// 设备名，仅用于展示。
    device: Mutex<String>,
    /// 当前状态码，见 `state()`。
    state: AtomicU8,
}

impl Shared {
    pub fn new(device: String) -> Self {
        Self {
            active: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            loading: AtomicBool::new(false),
            failed: Mutex::new(None),
            output_error: Mutex::new(None),
            track: Mutex::new(None),
            backend: Mutex::new(None),
            probed: Mutex::new(None),
            baseline_ms: AtomicU64::new(0),
            seek_epoch: AtomicU64::new(0),
            position_ms: AtomicU64::new(0),
            seek_remainder_ns: AtomicU64::new(0),
            duration_ms: AtomicU64::new(0),
            loop_epoch: AtomicU64::new(0),
            loop_start_ms: AtomicU64::new(0),
            loop_end_ms: AtomicU64::new(0),
            ab_epoch: AtomicU64::new(0),
            ab_start_ms: AtomicU64::new(0),
            ab_end_ms: AtomicU64::new(0),
            volume_bits: AtomicU32::new(0.8f32.to_bits()),
            speed_bits: AtomicU32::new(1.0f32.to_bits()),
            finished_serial: AtomicU64::new(0),
            queue_index: AtomicU64::new(u64::MAX),
            repeat: AtomicU8::new(0),
            shuffle: AtomicBool::new(false),
            flush: AtomicBool::new(false),
            short_fade_epoch: AtomicU64::new(0),
            short_fade_done: AtomicU64::new(0),
            short_fade_boundary_ms: AtomicU64::new(0),
            rate: AtomicU32::new(48_000),
            out_channels: AtomicU16::new(2),
            viz: Mutex::new(Vec::new()),
            momentary_lufs: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            short_term_lufs: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            integrated_lufs: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            peak_dbfs: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            true_peak_dbtp: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            replay_factor: AtomicU32::new(1.0f32.to_bits()),
            replay_enabled: AtomicBool::new(true),
            fx: FxParams::new(),
            device: Mutex::new(device),
            state: AtomicU8::new(0),
        }
    }

    pub fn set_device(&self, rate: u32, channels: u16, name: String) {
        self.rate.store(rate, Ordering::Relaxed);
        self.out_channels.store(channels, Ordering::Relaxed);
        if let Ok(mut device) = self.device.lock() {
            *device = name;
        }
    }

    pub fn device_name(&self) -> String {
        self.device
            .lock()
            .map(|name| name.clone())
            .unwrap_or_default()
    }

    /// 流错误回调不是实时音频回调，可以用互斥量把原因留给 UI。
    pub fn report_output_error(&self, message: String) {
        if let Ok(mut slot) = self.output_error.lock() {
            *slot = Some(message);
        }
    }

    /// 每次恢复尝试只取一次，避免 UI 每帧重复重开同一处故障。
    pub fn take_output_error(&self) -> Option<String> {
        self.output_error
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// 音频回调是否应该往外送样本。
    pub fn should_render(&self) -> bool {
        self.active.load(Ordering::Relaxed)
            && !self.paused.load(Ordering::Relaxed)
            && !self.loading.load(Ordering::Relaxed)
    }

    /// 音频回调每 100 ms 发布一次读数。
    pub fn publish_meter(&self, reading: Reading) {
        self.momentary_lufs
            .store(reading.momentary.to_bits(), Ordering::Relaxed);
        self.short_term_lufs
            .store(reading.short_term.to_bits(), Ordering::Relaxed);
        self.integrated_lufs
            .store(reading.integrated.to_bits(), Ordering::Relaxed);
        self.peak_dbfs
            .store(reading.peak.to_bits(), Ordering::Relaxed);
        self.true_peak_dbtp
            .store(reading.true_peak.to_bits(), Ordering::Relaxed);
    }

    fn loudness(&self) -> Reading {
        Reading {
            momentary: f32::from_bits(self.momentary_lufs.load(Ordering::Relaxed)),
            short_term: f32::from_bits(self.short_term_lufs.load(Ordering::Relaxed)),
            integrated: f32::from_bits(self.integrated_lufs.load(Ordering::Relaxed)),
            peak: f32::from_bits(self.peak_dbfs.load(Ordering::Relaxed)),
            true_peak: f32::from_bits(self.true_peak_dbtp.load(Ordering::Relaxed)),
        }
    }

    /// 换曲目时由解码线程写入：标签里没写会退回 1.0。
    pub(crate) fn set_replay_gain(&self, track: &TrackMeta) {
        let factor = track.replay_gain_factor().unwrap_or(1.0);
        self.replay_factor
            .store(factor.to_bits(), Ordering::Relaxed);
    }

    /// 音频回调每块读一次。关掉重放增益时恒为 1.0。
    pub fn replay_gain(&self) -> f32 {
        if !self.replay_enabled.load(Ordering::Relaxed) {
            return 1.0;
        }
        f32::from_bits(self.replay_factor.load(Ordering::Relaxed)).clamp(0.0, 8.0)
    }

    pub fn set_replay_gain_enabled(&self, enabled: bool) {
        self.replay_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn set_mode(&self, mode: QueueMode) {
        self.repeat.store(mode.repeat.code(), Ordering::Relaxed);
        self.shuffle.store(mode.shuffle, Ordering::Relaxed);
    }

    pub fn mode(&self) -> QueueMode {
        QueueMode {
            repeat: Repeat::from_code(self.repeat.load(Ordering::Relaxed)),
            shuffle: self.shuffle.load(Ordering::Relaxed),
        }
    }

    pub fn set_queue_index(&self, index: Option<usize>) {
        let value = index.map(|index| index as u64).unwrap_or(u64::MAX);
        self.queue_index.store(value, Ordering::Relaxed);
    }

    fn queue_index(&self) -> Option<usize> {
        match self.queue_index.load(Ordering::Relaxed) {
            u64::MAX => None,
            value => Some(value as usize),
        }
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }

    /// 把 0..1 的推子位置换成增益。用平方曲线：人耳对响度的感知更接近能量，
    /// 线性推子在低端会显得「一过半就很大」。
    pub fn gain(&self) -> f32 {
        let volume = self.volume();
        if volume <= 0.001 {
            // 推到底就是真静音，而不是「很小声」。
            return 0.0;
        }
        (volume * volume).clamp(0.0, 1.0)
    }

    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed_bits.load(Ordering::Relaxed)).clamp(0.25, 4.0)
    }

    pub fn set_speed(&self, speed: f32) {
        self.speed_bits
            .store(speed.clamp(0.25, 4.0).to_bits(), Ordering::Relaxed);
    }

    /// 当前位置（秒）。解码线程改速度时要拿它重新对齐。
    ///
    /// 毫秒数由音频回调推进，亚毫秒余数来自最近一次 seek：两者相加，
    /// `position_seconds()` → 工程帧的往返才是零误差的。
    pub fn position_seconds(&self) -> f64 {
        let whole = self.position_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let rest = self.seek_remainder_ns.load(Ordering::Relaxed) as f64 / 1e9;
        whole + rest
    }

    /// 设置 DAW 循环区间（毫秒）。区间写入与回调读取之间不加锁。
    pub fn set_loop_range(&self, range: Option<(u64, u64)>) {
        let (start, end) = range.unwrap_or((0, 0));
        let (start, end) = if start < end { (start, end) } else { (0, 0) };
        self.loop_epoch.fetch_add(1, Ordering::AcqRel);
        self.loop_start_ms.store(start, Ordering::Relaxed);
        self.loop_end_ms.store(end, Ordering::Relaxed);
        self.loop_epoch.fetch_add(1, Ordering::Release);
    }

    /// 把连续增长的输出时钟折回循环区间；写区间途中的一帧先显示未映射位置。
    pub(crate) fn loop_position_ms(&self, position: u64) -> u64 {
        let epoch = self.loop_epoch.load(Ordering::Acquire);
        if epoch & 1 == 1 {
            return position;
        }
        let start = self.loop_start_ms.load(Ordering::Relaxed);
        let end = self.loop_end_ms.load(Ordering::Relaxed);
        if self.loop_epoch.load(Ordering::Acquire) != epoch || start >= end || position < end {
            return position;
        }
        start + (position - end) % (end - start)
    }

    pub fn seek_to(&self, seconds: f64) {
        self.rebase_clock(seconds);
        self.seek_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// A/B 重复区间至少要有这么长（毫秒）。
    ///
    /// 太短的区间只会让解码线程不停 seek，听感是一段嗡嗡声，不如按「没开」处理。
    const MIN_AB_LOOP_MS: u64 = 100;

    /// 设置 A/B 重复区间（秒）；`None` 关闭。区间不合法时按关闭处理。
    pub fn set_ab_loop(&self, range: Option<(f64, f64)>) {
        let (start, end) = range.unwrap_or((0.0, 0.0));
        let start = (start.max(0.0) * 1000.0).round() as u64;
        let end = (end.max(0.0) * 1000.0).round() as u64;
        let (start, end) = if end >= start + Self::MIN_AB_LOOP_MS {
            (start, end)
        } else {
            (0, 0)
        };
        self.ab_epoch.fetch_add(1, Ordering::AcqRel);
        self.ab_start_ms.store(start, Ordering::Relaxed);
        self.ab_end_ms.store(end, Ordering::Relaxed);
        self.ab_epoch.fetch_add(1, Ordering::Release);
    }

    /// 当前的 A/B 区间（秒）。解码线程每轮读一次，没有开启时返回 `None`。
    pub fn ab_loop(&self) -> Option<(f64, f64)> {
        let epoch = self.ab_epoch.load(Ordering::Acquire);
        if epoch & 1 == 1 {
            return None;
        }
        let start = self.ab_start_ms.load(Ordering::Relaxed);
        let end = self.ab_end_ms.load(Ordering::Relaxed);
        if self.ab_epoch.load(Ordering::Acquire) != epoch || start >= end {
            return None;
        }
        Some((start as f64 / 1000.0, end as f64 / 1000.0))
    }

    /// 只把时钟原点挪到 `seconds`，不换 epoch。
    ///
    /// 切 take 时输出回调在淡出结束的那一帧调用：旧队列已经倒掉，接下来的样本
    /// 从切换点继续计数。换 epoch 会连响度表与效果链一起清零，这里不需要。
    pub fn rebase_clock(&self, seconds: f64) {
        let ns = (seconds.max(0.0) * 1e9).round().max(0.0) as u64;
        let ms = ns / 1_000_000;
        self.seek_remainder_ns
            .store(ns % 1_000_000, Ordering::Relaxed);
        self.baseline_ms.store(ms, Ordering::Relaxed);
        self.position_ms.store(ms, Ordering::Relaxed);
        self.ended.store(false, Ordering::Relaxed);
    }

    /// 请求一次「5 ms 淡出 → 清空排队样本 → 5 ms 淡入」，返回本次序号。
    pub fn request_short_fade(&self) -> u64 {
        self.short_fade_epoch.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn short_fade_epoch(&self) -> u64 {
        self.short_fade_epoch.load(Ordering::Acquire)
    }

    pub fn short_fade_done(&self) -> u64 {
        self.short_fade_done.load(Ordering::Acquire)
    }

    pub fn finish_short_fade(&self, epoch: u64) {
        self.short_fade_done.store(epoch, Ordering::Release);
    }

    pub fn set_short_fade_boundary_ms(&self, ms: u64) {
        self.short_fade_boundary_ms.store(ms, Ordering::Relaxed);
    }

    pub fn short_fade_boundary_seconds(&self) -> f64 {
        self.short_fade_boundary_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub fn set_error(&self, message: impl Into<String>) {
        if let Ok(mut slot) = self.failed.lock() {
            *slot = Some(message.into());
        }
        self.loading.store(false, Ordering::Relaxed);
        self.active.store(false, Ordering::Relaxed);
        self.ended.store(false, Ordering::Relaxed);
    }

    pub fn clear_error(&self) {
        if let Ok(mut slot) = self.failed.lock() {
            *slot = None;
        }
    }

    fn state(&self) -> u8 {
        self.state.load(Ordering::Relaxed)
    }

    fn set_state(&self, state: u8) {
        self.state.store(state, Ordering::Relaxed);
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    fn track(path: &str, duration: Option<Duration>) -> std::sync::Arc<TrackMeta> {
        let mut meta = TrackMeta::placeholder(Path::new(path));
        meta.duration = duration;
        std::sync::Arc::new(meta)
    }

    #[test]
    fn metadata_probed_before_load_is_not_lost() {
        let shared = Shared::new("测试设备".into());
        let path = "C:/music/sample.wav";

        // 后台探测先回来：此时引擎里还没有「当前曲目」，旧逻辑会直接丢掉。
        shared.refresh_track(track(path, Some(Duration::from_secs(41))));
        assert_eq!(shared.snapshot().duration, 0.0);

        // Load 命令随后才到，拿的还是占位曲目；应该把探测结果补回来。
        shared.begin_load(track(path, None));
        assert_eq!(shared.snapshot().duration, 41.0);
        assert_eq!(
            shared.snapshot().track.and_then(|track| track.duration),
            Some(Duration::from_secs(41))
        );
    }

    #[test]
    fn seeking_keeps_sub_millisecond_precision() {
        // DAW 按帧定位：48 kHz 下 1 毫秒是 48 帧，丢掉余数就不是「误差 0」了。
        let shared = Shared::new("测试设备".into());
        let rate = 48_000u32;
        for frames in [0u64, 1, 47, 48, 12_345, 123_456_789] {
            shared.seek_to(frames as f64 / rate as f64);
            let back = (shared.position_seconds() * rate as f64).round() as u64;
            assert_eq!(back, frames, "定位到 {frames} 帧应当零误差");
        }
        shared.seek_to(2.5);
        assert_eq!(shared.position_seconds(), 2.5);
    }

    #[test]
    fn probe_result_for_another_track_is_not_applied() {
        let shared = Shared::new("测试设备".into());
        let path = PathBuf::from("C:/music/a.wav");
        shared.begin_load(track(path.to_str().unwrap(), None));

        shared.refresh_track(track("C:/music/b.wav", Some(Duration::from_secs(3))));
        assert_eq!(shared.snapshot().duration, 0.0);

        shared.refresh_track(track(path.to_str().unwrap(), Some(Duration::from_secs(7))));
        assert_eq!(shared.snapshot().duration, 7.0);
    }

    #[test]
    fn output_error_is_consumed_once() {
        let shared = Shared::new("test".into());
        shared.report_output_error("设备断开".into());
        assert_eq!(shared.take_output_error().as_deref(), Some("设备断开"));
        assert_eq!(shared.take_output_error(), None);
    }

    #[test]
    fn loop_clock_wraps_at_the_end_for_every_lap() {
        let shared = Shared::new("test".into());
        shared.set_loop_range(Some((2_000, 5_000)));
        assert_eq!(shared.loop_position_ms(1_999), 1_999);
        assert_eq!(shared.loop_position_ms(4_999), 4_999);
        assert_eq!(shared.loop_position_ms(5_000), 2_000);
        assert_eq!(shared.loop_position_ms(5_500), 2_500);
        assert_eq!(shared.loop_position_ms(11_000), 2_000);

        shared.set_loop_range(None);
        assert_eq!(shared.loop_position_ms(11_000), 11_000);
    }

    #[test]
    fn ab_loop_round_trips_and_rejects_degenerate_ranges() {
        let shared = Shared::new("test".into());
        assert_eq!(shared.ab_loop(), None);

        shared.set_ab_loop(Some((2.5, 9.0)));
        assert_eq!(shared.ab_loop(), Some((2.5, 9.0)));

        // B 不在 A 后面（或区间太短）时按「没开」处理，免得解码线程反复 seek。
        shared.set_ab_loop(Some((9.0, 2.5)));
        assert_eq!(shared.ab_loop(), None);
        shared.set_ab_loop(Some((3.0, 3.02)));
        assert_eq!(shared.ab_loop(), None);

        shared.set_ab_loop(Some((1.0, 4.0)));
        shared.set_ab_loop(None);
        assert_eq!(shared.ab_loop(), None);
    }

    #[test]
    fn short_fade_handshake_reports_the_requested_epoch_and_boundary() {
        let shared = Shared::new("测试设备".into());
        assert_eq!(shared.short_fade_done(), 0);
        let epoch = shared.request_short_fade();
        assert_eq!(shared.short_fade_epoch(), epoch);
        shared.set_short_fade_boundary_ms(1_234);
        shared.finish_short_fade(epoch);
        assert_eq!(shared.short_fade_done(), epoch);
        assert_eq!(shared.short_fade_boundary_seconds(), 1.234);
    }

    #[test]
    fn rebasing_the_clock_does_not_reset_the_seek_epoch() {
        let shared = Shared::new("测试设备".into());
        let before = shared.seek_epoch.load(Ordering::Relaxed);
        shared.rebase_clock(1.25);
        assert_eq!(shared.seek_epoch.load(Ordering::Relaxed), before);
        assert_eq!(shared.position_seconds(), 1.25);
        shared.seek_to(2.5);
        assert_eq!(shared.seek_epoch.load(Ordering::Relaxed), before + 1);
    }
}
