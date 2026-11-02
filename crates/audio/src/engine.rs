//! 播放引擎：UI 只跟 `Player` 说话，不碰线程、缓冲与状态机。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use ringbuf::traits::{Observer as _, Producer as _};

use crate::decode::{self, Decoder, StreamSpec};
use crate::meta::TrackMeta;
use crate::output::{self, OutputConfig, OutputProducer};
use crate::resample::StreamResampler;
use crate::state::{PlaybackState, QueueMode, Repeat, Shared, Snapshot};

/// 队列里的一首曲子。UI 可以在 `TrackMeta` 还没读完标签时先塞占位进来。
///
/// 分轨曲目的路径相同，靠 [`TrackMeta::window`] 与别的曲目区分。
pub type Track = Arc<TrackMeta>;

/// 两首曲目是不是同一个。CUE 分轨的路径一样，只看路径会把整张碟当成一首。
pub fn same_track(a: &TrackMeta, b: &TrackMeta) -> bool {
    a.path == b.path && a.window == b.window
}

enum Command {
    /// 换一批曲目。`start` 是 `items` 的下标；`play` 为假表示只同步列表。
    SetQueue {
        items: Vec<Track>,
        start: Option<usize>,
        play: bool,
    },
    SetPaused(bool),
    Seek(f64),
    /// 下一首 / 上一首（手动操作，到头会绕回另一端）。
    Next,
    Prev,
    SetMode(QueueMode),
    /// 变速：重建重采样器，并从当前位置重新对齐。
    SetSpeed(f32),
    /// 清空当前曲目。
    Stop,
}

pub struct Player {
    shared: Arc<Shared>,
    command_tx: Sender<Command>,
    /// cpal 的 stream 必须在整个播放期间存活，drop 即停声。
    _stream: cpal::Stream,
    config: OutputConfig,
}

impl Player {
    /// 打开默认输出设备并启动解码线程。
    pub fn new() -> anyhow::Result<Self> {
        let shared = Arc::new(Shared::new("默认设备".into()));
        let (stream, config, producer) = output::open(&shared)?;
        shared.set_device(config.rate, config.channels, config.device.clone());

        let (command_tx, command_rx) = channel();
        let worker_shared = shared.clone();
        let target_rate = config.rate;
        std::thread::Builder::new()
            .name("audio-decode".into())
            .spawn(move || decode_loop(worker_shared, command_rx, producer, target_rate))
            .context("启动解码线程失败")?;

        Ok(Self {
            shared,
            command_tx,
            _stream: stream,
            config,
        })
    }

    pub fn config(&self) -> &OutputConfig {
        &self.config
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.snapshot()
    }

    /// 频谱图数据：最近一小段单声道样本（可能为空）。
    pub fn spectrum(&self) -> Vec<f32> {
        self.shared
            .viz
            .try_lock()
            .map(|viz| viz.clone())
            .unwrap_or_default()
    }

    /// 只播一首（命令行参数、单文件拖放）。
    pub fn load(&self, track: Track) {
        self.play(vec![track], 0);
    }

    /// 从 `index` 开播，并把整条列表交给引擎当队列。
    ///
    /// 「接下来播什么」从此只有引擎知道：UI 不再自己算下一首，无缝切轨与随机
    /// 才有唯一的真相来源（见 `docs/adr/0003`）。
    pub fn play(&self, items: Vec<Track>, index: usize) {
        let _ = self.command_tx.send(Command::SetQueue {
            items,
            start: Some(index),
            play: true,
        });
    }

    /// 列表增删 / 重排之后同步给引擎。
    ///
    /// 正在播的那首如果还在队列里就继续播，位置不变；不在了就等这一首播完再停。
    pub fn set_queue(&self, items: Vec<Track>) {
        let _ = self.command_tx.send(Command::SetQueue {
            items,
            start: None,
            play: false,
        });
    }

    pub fn next(&self) {
        let _ = self.command_tx.send(Command::Next);
    }

    pub fn prev(&self) {
        let _ = self.command_tx.send(Command::Prev);
    }

    pub fn set_mode(&self, mode: QueueMode) {
        let _ = self.command_tx.send(Command::SetMode(mode));
    }

    /// 标签是后补的：列表先放占位曲目就能立刻开播，等 `lofty` 探测完再回填。
    /// 不回填的话，这条路径起来的曲子时长永远是 0——进度条没有比例、总时长显示 0:00。
    /// 只更新「当前正在播的这首」，避免把别的曲子的时长写到进度条上。
    pub fn refresh_metadata(&self, track: Track) {
        self.shared.refresh_track(track);
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.command_tx.send(Command::SetPaused(paused));
    }

    /// 在「播放/暂停」之间切换。没有音源时什么也不做。
    pub fn toggle_pause(&self) {
        let snapshot = self.shared.snapshot();
        match snapshot.state {
            PlaybackState::Playing => self.set_paused(true),
            PlaybackState::Paused | PlaybackState::Ended => self.set_paused(false),
            _ => {}
        }
    }

    /// 跳到 `seconds` 秒。
    ///
    /// 位置要等解码线程真的 seek 成功才更新：失败时进度条不该跳到一个
    /// 其实没到达的地方，否则用户会以为「跳过去了但没声音」。
    pub fn seek(&self, seconds: f64) {
        let _ = self.command_tx.send(Command::Seek(seconds));
    }

    pub fn set_volume(&self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        // 音频回调每块都读这个原子量，不需要经过解码线程。
        self.shared
            .volume_bits
            .store(volume.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }

    /// 开关重放增益。改的是音频回调直接读的原子量，不用经过解码线程。
    pub fn set_replay_gain(&self, enabled: bool) {
        self.shared.set_replay_gain_enabled(enabled);
    }

    /// 效果链参数。UI 直接写原子量，音频回调每块同步一次。
    pub fn fx(&self) -> &crate::dsp::FxParams {
        &self.shared.fx
    }

    /// 变速播放。改变的是重采样比例，音调会跟着变（不是时间伸缩）。
    pub fn set_speed(&self, speed: f32) {
        let _ = self.command_tx.send(Command::SetSpeed(speed));
    }

    pub fn stop(&self) {
        let _ = self.command_tx.send(Command::Stop);
    }

    /// 系统里有没有 ffmpeg —— 决定「所有格式」是不是真的成立。
    pub fn ffmpeg_available() -> bool {
        decode::ffmpeg::available()
    }
}

struct Session {
    decoder: Box<dyn Decoder>,
    /// 源流参数：变速时要按它重建重采样器。
    spec: StreamSpec,
    resampler: Option<StreamResampler>,
    /// 上次没塞进环形缓冲的样本（缓冲满时会出现）。
    pending: Vec<f32>,
    finished: bool,
    /// 解码完毕、缓冲已空，等这一小段时间再判定「播完」，
    /// 免得设备缓冲里最后几十毫秒还没出声就被切歌。
    drain_deadline: Option<Instant>,
    /// 这一首是否已经尝试过预读下一首。放在会话里，换歌时自动归零。
    prefetch_attempted: bool,
}

/// 已经打开、还没接上播放的下一首。
///
/// 预读的全部意义在于「提前」：等当前这首放完再打开文件，那几十毫秒就是
/// 用户听到的空隙。
struct Prepared {
    decoder: Box<dyn Decoder>,
    spec: StreamSpec,
    resampler: Option<StreamResampler>,
}

/// 引擎持有的播放队列：曲目序列 + 播放顺序 + 游标。
///
/// `items` 是用户看到的顺序，`order` 是播放顺序。随机播放**不是**「每次随机挑
/// 下一首」，而是先算好一个打乱序列 —— 只有这样「上一首」才有定义。
struct Queue {
    items: Vec<Track>,
    order: Vec<usize>,
    /// `order` 里的位置。等于 `order.len()` 表示「当前这首已被移出队列」。
    cursor: usize,
    mode: QueueMode,
    seed: u64,
}

impl Queue {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            order: Vec::new(),
            cursor: 0,
            mode: QueueMode::default(),
            seed: seed_now(),
        }
    }

    fn current(&self) -> Option<Track> {
        self.order
            .get(self.cursor)
            .and_then(|index| self.items.get(*index))
            .cloned()
    }

    fn current_index(&self) -> Option<usize> {
        self.order.get(self.cursor).copied()
    }

    fn set_items(&mut self, items: Vec<Track>, keep: Option<Track>) {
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

    fn jump_to(&mut self, index: usize) {
        if let Some(position) = self.order.iter().position(|item| *item == index) {
            self.cursor = position;
        }
    }

    /// 手动上/下一首：到两端会绕回另一端。
    fn step_wrapping(&mut self, delta: isize) -> Option<Track> {
        if self.order.is_empty() {
            return None;
        }
        let len = self.order.len() as isize;
        let cursor = self.cursor.min(len as usize) as isize;
        self.cursor = (cursor + delta).rem_euclid(len) as usize;
        self.current()
    }

    /// 一首播完之后该接什么。`None` 表示整条队列播完了。
    fn advance_auto(&mut self) -> Option<Track> {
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

    fn set_mode(&mut self, mode: QueueMode) {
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

/// 请求音频回调清空环形缓冲，并等它真的清完（`flush` 由回调置回 false）。
///
/// 读指针只有回调能移动，所以解码线程只能「请求 + 等确认」。不等确认就往缓冲里
/// 写新数据的话，新数据会被这次清空顺手倒掉——短曲子会整首变成静音。
/// 设备被拔掉、流出不来时回调根本不会跑，所以只等一小会儿就放弃，别把解码线程卡死。
fn flush_and_wait(shared: &Shared) {
    shared
        .flush
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_millis(150);
    while shared.flush.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn decode_loop(
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    mut producer: OutputProducer,
    target_rate: u32,
) {
    let mut session: Option<Session> = None;
    let mut queue = Queue::new();
    // 速度只在解码线程里用：每次重采样器重建都要按它算目标比例。
    let mut speed = shared.speed();
    // 已经读好、等着接上的下一首。
    let mut prefetched: Option<(Track, Prepared)> = None;
    shared.set_mode(queue.mode);

    loop {
        // —— 1. 取命令 ——
        let command = if session.is_none() {
            // 没有会话时阻塞等待，别空转烧 CPU。
            match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => return,
            }
        } else {
            match commands.try_recv() {
                Ok(command) => Some(command),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        };

        if let Some(command) = command {
            match command {
                Command::SetQueue { items, start, play } => {
                    let keep = queue.current();
                    // 只同步列表时保留当前这首；指定了起点就当作用户点了某一首。
                    queue.set_items(items, if play { None } else { keep });
                    if play {
                        // 用户点了别的曲子：预读的那首不再是要接的那首。
                        prefetched = None;
                        queue.jump_to(start.unwrap_or(0));
                        // 先把上一首留在缓冲里的尾巴丢掉，**并且等回调真的丢完**再开始
                        // 解码新曲子。顺序很重要：如果先 mark_ready 再置 flush，回调可能
                        // 在新数据已经填满缓冲之后才跑，那次「清尾巴」会把整首新曲子一起
                        // 倒掉（短曲子直接变成一段静音，位置却照走）。
                        flush_and_wait(&shared);
                        session = queue
                            .current()
                            .and_then(|track| start_session(&shared, track, target_rate, speed));
                    }
                    shared.set_queue_index(queue.current_index());
                }
                Command::Next | Command::Prev => {
                    let delta = if matches!(command, Command::Next) {
                        1
                    } else {
                        -1
                    };
                    prefetched = None;
                    if queue.step_wrapping(delta).is_some() {
                        flush_and_wait(&shared);
                        session = queue
                            .current()
                            .and_then(|track| start_session(&shared, track, target_rate, speed));
                    }
                    shared.set_queue_index(queue.current_index());
                }
                Command::SetMode(mode) => {
                    queue.set_mode(mode);
                    shared.set_mode(mode);
                    shared.set_queue_index(queue.current_index());
                }
                Command::SetSpeed(value) => {
                    speed = value.clamp(0.25, 4.0);
                    shared.set_speed(speed);
                    // 预读好的那首是按旧速度打开的，扔掉重来。
                    prefetched = None;
                    if let Some(active) = session.as_mut() {
                        match build_resampler(active.spec, target_rate, speed) {
                            Ok(resampler) => {
                                active.resampler = resampler;
                                // 缓冲里压着的还是旧速度的音频：倒掉并从当前位置重新对齐，
                                // 否则改完速度要先听完那两秒才生效，进度条还会和声音脱节。
                                let position = shared.position_seconds();
                                if active
                                    .decoder
                                    .seek(Duration::from_secs_f64(position))
                                    .is_ok()
                                {
                                    active.pending.clear();
                                    active.finished = false;
                                    active.drain_deadline = None;
                                    shared.seek_to(position);
                                    flush_and_wait(&shared);
                                }
                            }
                            Err(error) => shared.set_error(format!("变速失败：{error:#}")),
                        }
                    }
                }
                Command::SetPaused(paused) => {
                    shared
                        .paused
                        .store(paused, std::sync::atomic::Ordering::Relaxed);
                    if !paused && shared.ended.load(std::sync::atomic::Ordering::Relaxed) {
                        // 在「播完」状态按播放：从头再来。最后一首播完后会话已经
                        // 丢掉，先重新开流；自动切歌时 Load 会先清掉 ended，不走这里。
                        if session.is_none()
                            && let Some(track) =
                                shared.track.lock().ok().and_then(|slot| slot.clone())
                        {
                            session = start_session(&shared, track, target_rate, speed);
                        }
                        if let Some(session) = session.as_mut() {
                            let _ = session.decoder.seek(Duration::ZERO);
                            if let Some(resampler) = session.resampler.as_mut() {
                                resampler.reset();
                            }
                            session.finished = false;
                            session.drain_deadline = None;
                            // 播完时可能还剩一点重采样尾巴没推完，别让它在新一轮开头响。
                            session.pending.clear();
                            shared.seek_to(0.0);
                            shared
                                .ended
                                .store(false, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
                Command::Seek(seconds) => {
                    prefetched = None;
                    let seconds = seconds.max(0.0);
                    // 播完之后会话已经丢掉（最后一遍播完就停在这里，切歌由 UI 负责）。
                    // 这时拖动进度条应该重新开流，而不是什么都不发生。
                    if session.is_none()
                        && shared.ended.load(std::sync::atomic::Ordering::Relaxed)
                        && let Some(track) = shared.track.lock().ok().and_then(|slot| slot.clone())
                    {
                        session = start_session(&shared, track, target_rate, speed);
                    }
                    if let Some(session) = session.as_mut() {
                        let to = Duration::from_secs_f64(seconds);
                        match session.decoder.seek(to) {
                            Ok(()) => {
                                if let Some(resampler) = session.resampler.as_mut() {
                                    resampler.reset();
                                }
                                session.finished = false;
                                session.drain_deadline = None;
                                session.pending.clear();
                                // seek 之前缓冲里还压着最多两秒的「旧位置」音频，
                                // 不丢掉的话，松手以后要过一会儿才听到新位置的声音。
                                shared.clear_error();
                                shared.seek_to(seconds);
                                flush_and_wait(&shared);
                            }
                            Err(error) => {
                                // seek 失败不该停掉播放：继续从当前位置放，但要让用户知道。
                                shared.set_error(format!("跳转失败：{error:#}"));
                            }
                        }
                    }
                }
                Command::Stop => {
                    prefetched = None;
                    session = None;
                    if let Ok(mut track) = shared.track.lock() {
                        *track = None;
                    }
                    shared
                        .active
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    shared
                        .flush
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    shared.set_queue_index(None);
                }
            }
            continue;
        }

        let Some(active) = session.as_mut() else {
            continue;
        };

        // —— 2. 暂停时不生产 ——
        if shared.paused.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(12));
            continue;
        }

        // —— 3. 解码完毕：缓冲里还压着尾巴，趁这段时间把下一首读好 ——
        if active.finished {
            // 每首只试一次。try 失败就按「队列到头」处理，免得一路跳着报错。
            if !active.prefetch_attempted {
                active.prefetch_attempted = true;
                if let Some(track) = queue.advance_auto() {
                    match prepare_session(&track, target_rate, speed) {
                        Ok(prepared) => prefetched = Some((track, prepared)),
                        Err(error) => shared.set_error(format!("{error:#}")),
                    }
                }
            }

            // 尾巴先补进缓冲（缓冲满时会有残留），然后立刻接上下一首。
            if !active.pending.is_empty() {
                let written = producer.push_slice(&active.pending);
                active.pending.drain(..written);
            }
            if let Some((track, prepared)) = prefetched.take()
                && active.pending.is_empty()
            {
                // 关键：缓冲里还压着上一首的尾巴时就换会话，新数据直接跟在后面，
                // 中间没有静音，也不需要先 flush。
                session = Some(start_session_seamless(&shared, track, prepared));
                shared.set_queue_index(queue.current_index());
                continue;
            }

            if producer.occupied_len() == 0 {
                let deadline = *active
                    .drain_deadline
                    .get_or_insert_with(|| Instant::now() + Duration::from_millis(80));
                if Instant::now() >= deadline {
                    // 队列真的到头了（或者下一首打不开）。
                    shared.mark_finished();
                    session = None;
                }
            } else {
                active.drain_deadline = None;
            }
            std::thread::sleep(Duration::from_millis(8));
            continue;
        }

        // —— 4. 先把上次没写完的补上 ——
        if !active.pending.is_empty() {
            let written = producer.push_slice(&active.pending);
            active.pending.drain(..written);
            if !active.pending.is_empty() {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
        }

        // 缓冲还够大就不再解码，让它自然填满。
        if producer.vacant_len() < 4096 {
            std::thread::sleep(Duration::from_millis(3));
            continue;
        }

        // —— 5. 解一块 ——
        match active.decoder.next_chunk() {
            Ok(Some(chunk)) => {
                let mut out = Vec::with_capacity(chunk.len());
                match active.resampler.as_mut() {
                    Some(resampler) => resampler.process(&chunk, &mut out),
                    None => out = chunk,
                }
                let written = producer.push_slice(&out);
                if written < out.len() {
                    active.pending.extend_from_slice(&out[written..]);
                }
            }
            Ok(None) => {
                // 把重采样器里剩的尾巴也送出去。
                if let Some(resampler) = active.resampler.as_mut() {
                    let mut tail = Vec::new();
                    resampler.finish(&mut tail);
                    if !tail.is_empty() {
                        let written = producer.push_slice(&tail);
                        if written < tail.len() {
                            active.pending.extend_from_slice(&tail[written..]);
                        }
                    }
                }
                active.finished = true;
            }
            Err(error) => {
                shared.set_error(format!("{error:#}"));
                session = None;
            }
        }
    }
}

/// 按播放速度算重采样目标。
///
/// 变速就是改这个比例：设备仍按 `target_rate` 消费，重采样器多吐或少吐，
/// 素材就快放或慢放。代价是音调跟着变（磁带效应），不是时间伸缩。
fn resample_target(target_rate: u32, speed: f32) -> u32 {
    ((target_rate as f32 * speed).round() as u32).clamp(8_000, 384_000)
}

fn build_resampler(
    spec: StreamSpec,
    target_rate: u32,
    speed: f32,
) -> anyhow::Result<Option<StreamResampler>> {
    let target = resample_target(target_rate, speed);
    if spec.rate == target {
        return Ok(None);
    }
    Ok(Some(StreamResampler::new(
        spec.rate,
        target,
        spec.channels.max(1) as usize,
    )?))
}

/// 打开一条解码流，但不碰任何共享状态 —— 给「提前读下一首」用。
fn prepare_session(track: &Track, target_rate: u32, speed: f32) -> anyhow::Result<Prepared> {
    let decoder = decode::open_range(&track.path, target_rate, track.window)?;
    let spec = decoder.spec();
    let resampler = build_resampler(spec, target_rate, speed)?;
    Ok(Prepared {
        decoder,
        spec,
        resampler,
    })
}

fn start_session(
    shared: &Arc<Shared>,
    track: Track,
    target_rate: u32,
    speed: f32,
) -> Option<Session> {
    shared.begin_load(track.clone());
    match prepare_session(&track, target_rate, speed) {
        Ok(prepared) => Some(activate(shared, &track, prepared)),
        Err(error) => {
            shared.set_error(format!("{error:#}"));
            None
        }
    }
}

/// 无缝接上已经预读好的下一首：不经过 Loading，输出不会停。
fn start_session_seamless(shared: &Arc<Shared>, track: Track, prepared: Prepared) -> Session {
    shared.begin_seamless_load(track.clone());
    activate(shared, &track, prepared)
}

fn activate(shared: &Arc<Shared>, track: &Track, prepared: Prepared) -> Session {
    let duration_ms = track.duration.map(|d| d.as_millis() as u64).unwrap_or(0);
    shared.mark_ready(prepared.decoder.backend(), duration_ms);
    Session {
        decoder: prepared.decoder,
        spec: prepared.spec,
        resampler: prepared.resampler,
        pending: Vec::new(),
        finished: false,
        drain_deadline: None,
        prefetch_attempted: false,
    }
}

#[cfg(test)]
mod speed_tests {
    use super::*;

    #[test]
    fn speed_scales_the_resample_target() {
        assert_eq!(resample_target(48_000, 1.0), 48_000);
        assert_eq!(resample_target(48_000, 2.0), 96_000);
        assert_eq!(resample_target(48_000, 0.5), 24_000);
        // 极端值也不能算出 0 Hz 或离谱的比率。
        assert_eq!(resample_target(8_000, 0.25), 8_000);
        assert_eq!(resample_target(192_000, 4.0), 384_000);
    }

    #[test]
    fn unchanged_speed_needs_no_resampler() {
        let spec = StreamSpec {
            rate: 48_000,
            channels: 2,
        };
        assert!(build_resampler(spec, 48_000, 1.0).unwrap().is_none());
        assert!(build_resampler(spec, 48_000, 1.5).unwrap().is_some());
    }
}

/// 支持的格式清单（给设置页 / 帮助文本用）。
pub fn supported_formats() -> Vec<&'static str> {
    crate::format::dialog_extensions().to_vec()
}

/// 路径 → 占位曲目（读标签在 UI 的后台线程里做）。
pub fn placeholder_track(path: PathBuf) -> Track {
    Arc::new(TrackMeta::placeholder(&path))
}

/// 一个给 UI 用的全局锁：避免同时打开两个 Player 抢设备。
pub fn player_slot() -> &'static Mutex<()> {
    static SLOT: Mutex<()> = Mutex::new(());
    &SLOT
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use std::path::Path;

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
