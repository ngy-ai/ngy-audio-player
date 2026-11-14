//! 混音线程主循环：收命令、混一块、转成设备采样率、塞进环形缓冲。
//!
//! 和播放器的 `decode_loop` 结构一样，区别只在「一块」是由 [`Mixer`] 从多条轨
//! 叠加出来的，而不是从一个解码器顺序读出来的。

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ringbuf::traits::{Observer as _, Producer as _};

use ngy_audio_engine::input::InputProducer;
use ngy_audio_engine::output::OutputProducer;
use ngy_audio_engine::resample::StreamResampler;
use ngy_audio_engine::state::Shared;

use crate::project::Project;
use crate::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::automation_write::Recorder;
use super::mixer::{AutoReadback, MeterBank, Mixer};
use super::monitor;
use super::params::ParamSnapshot;
use super::record::{Punch, PunchTrim, RecordSession};
use super::{BLOCK_FRAMES, Command, StoppedRecord};

/// 界面与混音线程共享的两样东西：连续量参数快照与电平表。
///
/// 打包在一起只是因为 `mix_loop` 的参数已经够多，两者都是「UI 写、混音读、
/// 全程不重建」的同类东西。
pub(super) struct UiChannels {
    pub(super) params: Arc<ParamSnapshot>,
    pub(super) meters: Arc<MeterBank>,
    /// 自动化回放值：混音线程写、界面读，句柄在重建之间保持稳定。
    pub(super) readback: Arc<AutoReadback>,
    /// 欠载计数：缓冲见底时加一，诊断面板只读。
    pub(super) underruns: Arc<AtomicU64>,
    /// 插件槽的错误原因。只在重建混音器时写一次，不在 `mix` 里碰它。
    pub(super) plugin_errors: Arc<Mutex<Vec<String>>>,
}

/// 录音时挂在混音线程上的取样器。
///
/// 输入设备交付的是**设备率**样本（见 `ngy_audio_engine::input`），工程率不同就在
/// 这里转一次：这是非实时线程，扩容不会被回调听到。
struct RecordTap {
    session: RecordSession,
    producer: InputProducer,
    resampler: Option<StreamResampler>,
    /// 区间录音的裁剪：只把手伸进区间的那一截写进会话。
    trim: PunchTrim,
    input: Vec<f32>,
    converted: Vec<f32>,
}

impl RecordTap {
    /// `origin` 是这一趟第一帧输入对应的工程帧，区间裁剪按它换算绝对位置。
    fn new(
        session: RecordSession,
        producer: InputProducer,
        project_rate: u32,
        punch: Option<Punch>,
        origin: Frames,
    ) -> anyhow::Result<Self> {
        let input_rate = producer.config().rate;
        let resampler = if input_rate == project_rate {
            None
        } else {
            Some(StreamResampler::new(input_rate, project_rate, 2)?)
        };
        Ok(Self {
            session,
            producer,
            resampler,
            trim: PunchTrim::new(punch, origin),
            input: vec![0.0; BLOCK_FRAMES * 2],
            converted: Vec::new(),
        })
    }

    /// 把设备缓冲里的样本全部搬进会话，顺便按监听增益存一份给输出。
    ///
    /// 每圈都调，别让设备缓冲一直满着。`heard` 由调用方清空——它是这一圈的
    /// 监听信号，下圈要重新攒。
    ///
    /// 区间外的样本照样要取走（不取设备缓冲就会满），只是不写盘：监听也照旧，
    /// 预卷时听得见自己才跟得上。
    fn pump(&mut self, monitor_gain: Option<f32>, heard: &mut Vec<f32>) {
        // 拆开借用：`source` 借的是 `converted` / `input`，同时还要写 `session` 和 `trim`。
        let Self {
            session,
            producer,
            resampler,
            trim,
            input,
            converted,
        } = self;
        loop {
            let read = producer.read(input);
            if read == 0 {
                break;
            }
            let frames = match resampler.as_mut() {
                Some(resampler) => {
                    converted.clear();
                    resampler.process(&input[..read], converted);
                    converted.len() / 2
                }
                None => read / 2,
            };
            let window = trim.window(frames);
            let source: &[f32] = match resampler {
                Some(_) => converted.as_slice(),
                None => &input[..read],
            };
            if !window.is_empty() {
                session.push(&source[window.start * 2..window.end * 2]);
            }
            if let Some(gain) = monitor_gain {
                heard.extend(source.iter().map(|sample| sample * gain));
            }
        }
    }

    /// 丢掉设备缓冲里还没取的样本。暂停 / 停止之后再取会让旧声音落到新位置。
    fn drain(&mut self) {
        while self.producer.read(&mut self.input) > 0 {}
    }

    /// 交回这一趟的区间：起点是真正写进文件的第一帧，`None` 时退回按下录音的位置。
    fn span(&self, fallback_start: Frames, playhead: Frames) -> (Frames, Frames) {
        let start = self.trim.first_frame().unwrap_or(fallback_start);
        // 区间录音的「应有长度」是区间本身；拿播放头算会把预卷也算进去，
        // 界面据此提示「录缺了」就会误报。
        let end = match self.trim.punch_frames() {
            Some(frames) => start + frames,
            None => playhead,
        };
        (start, end)
    }
}

pub(super) fn mix_loop(
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    mut producer: OutputProducer,
    project_rate: u32,
    mut device_rate: u32,
    ui: UiChannels,
    mut recorder: Recorder,
) {
    let UiChannels {
        params,
        meters,
        readback,
        underruns,
        plugin_errors,
    } = ui;
    let mut project: Option<Project> = None;
    let mut mixer: Option<Mixer> = None;
    let mut position: Frames = 0;
    let mut loop_range: Option<(Frames, Frames)> = None;
    // 每次重建混音器都顺手把插件槽的错误发布一次；只有结构变化才走这里，
    // `mix` 的每块路径绝不碰这把锁。沿用 `fresh_mixer` 这个名字包一层，
    // 下面十来处重建调用点就不用各带一份错误槽。
    let fresh_mixer = |project: &Project,
                       from: Frames,
                       params: &Arc<ParamSnapshot>,
                       armed: &[u64],
                       meters: &MeterBank| {
        let built = build_mixer(project, from, params, armed, meters, &readback);
        if let Ok(mut slot) = plugin_errors.lock() {
            *slot = built.plugin_errors();
        }
        built
    };
    // 正在写入的曲线 id。混音器也存一份：它要据此暂停回放这些曲线。
    let mut write_armed: Vec<u64> = Vec::new();
    // 每块采样出来的写入值。复用同一份 Vec，混音线程里不新申请内存。
    let mut write_scratch: Vec<(u64, f32)> = Vec::with_capacity(64);
    // 正在录的那一趟。`None` 就是没在录。
    let mut record: Option<RecordTap> = None;
    // 这一趟从哪一帧开始录。停止时和当前位置一起交回去，
    // 「片段长度」与「播放头走了多远」就是两个独立测出来的数，能互相校对。
    let mut record_from: Frames = 0;
    // 软件监听的线性增益。没人在监听时是 `None`，输入只进录音不透到输出。
    let mut monitor_gain: Option<f32> = None;
    // 这一圈攒下来的监听信号，叠进输出块之后清空。
    let mut heard: Vec<f32> = Vec::new();

    // 总线级别的重采样：工程率与设备率不同才需要。
    let mut resampler = if device_rate == project_rate {
        None
    } else {
        match StreamResampler::new(project_rate, device_rate, 2) {
            Ok(resampler) => Some(resampler),
            Err(error) => {
                store_error(&shared, &error);
                return;
            }
        }
    };

    let mut pending: Vec<f32> = Vec::new();
    let mut mixed: Vec<f32> = Vec::new();

    loop {
        // —— 1. 取命令 ——
        match commands.try_recv() {
            Ok(command) => {
                match command {
                    Command::SetProject(next, take_switch) => {
                        if take_switch {
                            // 换 take 时旧波形还压在 2 秒环形缓冲里：直接重建要等两秒才
                            // 听得到新 take，切换点还会咔一声。让输出回调先淡出、倒掉
                            // 旧队列，再按「已经听到」的位置重建，随后淡入。
                            position = switch_take_position(&shared, &next, project_rate);
                            let playing = shared.active.load(Ordering::Relaxed)
                                && !shared.paused.load(Ordering::Relaxed);
                            if playing {
                                let epoch = shared.request_short_fade();
                                if wait_for_short_fade(&shared, epoch) {
                                    position = seconds_to_frames(
                                        shared.short_fade_boundary_seconds(),
                                        project_rate,
                                    )
                                    .min(next.length());
                                } else {
                                    // 回调没响应（设备刚掉等）：退回硬切，别把混音线程卡住。
                                    shared.seek_to(frames_to_seconds(position, project_rate));
                                    flush_and_wait(&shared);
                                }
                            }
                            pending.clear();
                            mixer =
                                Some(fresh_mixer(&next, position, &params, &write_armed, &meters));
                        } else {
                            // 结构没变就只更新增益 / 声像系数：拖滑块会连续发很多次，
                            // 每次都重建解码器会让声音一顿一顿。
                            let updated =
                                mixer.as_mut().is_some_and(|mixer| mixer.update_from(&next));
                            if !updated {
                                // 工程变短时把播放头夹回范围内，否则会停在时间线之外。
                                position = position.min(next.length());
                                mixer = Some(fresh_mixer(
                                    &next,
                                    position,
                                    &params,
                                    &write_armed,
                                    &meters,
                                ));
                            }
                        }
                        let valid = valid_loop(loop_range, next.length());
                        if valid != loop_range {
                            loop_range = valid;
                            shared.set_loop_range(None);
                        }
                        // 监听的开关与增益都写在工程里：结构命令到了就重算一次。
                        monitor_gain = monitor::gain(&next);
                        project = Some(next);
                    }
                    Command::Play => {
                        if let Some(project) = &project {
                            let restart = match loop_range {
                                Some((start, end)) if position < start || position >= end => {
                                    Some(start)
                                }
                                None if position >= project.length() => Some(0),
                                _ => None,
                            };
                            if let Some(start) = restart {
                                position = start;
                                mixer = Some(fresh_mixer(
                                    project,
                                    start,
                                    &params,
                                    &write_armed,
                                    &meters,
                                ));
                            } else if mixer.is_none() {
                                mixer = Some(fresh_mixer(
                                    project,
                                    position,
                                    &params,
                                    &write_armed,
                                    &meters,
                                ));
                            }
                            // 先把播放头与回调计数对齐，再放行，否则会先听到
                            // 缓冲区里上一次的尾巴。
                            shared.seek_to(frames_to_seconds(position, project_rate));
                            flush_and_wait(&shared);
                            pending.clear();
                            shared.ended.store(false, Ordering::Relaxed);
                            shared.active.store(true, Ordering::Relaxed);
                            shared.paused.store(false, Ordering::Relaxed);
                        }
                    }
                    Command::Pause => {
                        // 暂停位置取「已经听到」的位置：解码侧早就跑在前面了。
                        position = seconds_to_frames(shared.position_seconds(), project_rate);
                        shared.paused.store(true, Ordering::Relaxed);
                        flush_and_wait(&shared);
                        pending.clear();
                        // 暂停期间的输入不能留到恢复后再录：那会把旧声音塞进新位置。
                        if let Some(tap) = record.as_mut() {
                            tap.drain();
                        }
                        // 解码游标已经超前，只能重建。之后可以改成回退而不是重开文件。
                        if let Some(project) = &project {
                            mixer = Some(fresh_mixer(
                                project,
                                position,
                                &params,
                                &write_armed,
                                &meters,
                            ));
                        }
                    }
                    Command::Seek(frames) => {
                        position = project
                            .as_ref()
                            .map_or(frames, |project| frames.min(project.length()));
                        if let Some((start, end)) = loop_range
                            && (position < start || position >= end)
                        {
                            position = start;
                        }
                        shared.seek_to(frames_to_seconds(position, project_rate));
                        flush_and_wait(&shared);
                        pending.clear();
                        if let Some(project) = &project {
                            mixer = Some(fresh_mixer(
                                project,
                                position,
                                &params,
                                &write_armed,
                                &meters,
                            ));
                        }
                    }
                    Command::SetLoop(range) => {
                        loop_range = project
                            .as_ref()
                            .and_then(|project| valid_loop(range, project.length()));
                        // 切循环时丢弃已经按旧范围预混的样本，并把输出时钟重新对齐。
                        position = seconds_to_frames(shared.position_seconds(), project_rate);
                        if let Some((start, end)) = loop_range
                            && (position < start || position >= end)
                        {
                            position = start;
                        }
                        shared.set_loop_range(loop_range.map(|(start, end)| {
                            (
                                (frames_to_seconds(start, project_rate) * 1000.0).round() as u64,
                                (frames_to_seconds(end, project_rate) * 1000.0).round() as u64,
                            )
                        }));
                        shared.seek_to(frames_to_seconds(position, project_rate));
                        flush_and_wait(&shared);
                        pending.clear();
                        if let Some(project) = &project {
                            mixer = Some(fresh_mixer(
                                project,
                                position,
                                &params,
                                &write_armed,
                                &meters,
                            ));
                        }
                    }
                    Command::StartRecord {
                        session,
                        producer,
                        punch,
                    } => {
                        // 录音要出声音：没在播就先把播放开起来。
                        if let Some(project) = &project {
                            if position >= project.length() {
                                position = 0;
                            }
                            mixer = Some(fresh_mixer(
                                project,
                                position,
                                &params,
                                &write_armed,
                                &meters,
                            ));
                            shared.seek_to(frames_to_seconds(position, project_rate));
                            flush_and_wait(&shared);
                            pending.clear();
                            shared.ended.store(false, Ordering::Relaxed);
                            shared.active.store(true, Ordering::Relaxed);
                            shared.paused.store(false, Ordering::Relaxed);
                        }
                        // 录的是「已经听到」的位置，不是解码游标：后者提前跑了
                        // 一整圈缓冲，拿它当起点会让片段比播放头长出好几秒。
                        // 区间录音也按这个位置换算样本的绝对坐标。
                        let origin = seconds_to_frames(shared.position_seconds(), project_rate);
                        match RecordTap::new(*session, producer, project_rate, punch, origin) {
                            Ok(tap) => {
                                record = Some(tap);
                                record_from = origin;
                            }
                            Err(error) => store_error(&shared, &error),
                        }
                    }
                    Command::StopRecord(reply) => {
                        if let Some(mut tap) = record.take() {
                            // 取干净再交回去：最后几百毫秒的样本还在设备缓冲里。
                            tap.pump(None, &mut heard);
                            heard.clear();
                            tap.drain();
                            let playhead =
                                seconds_to_frames(shared.position_seconds(), project_rate);
                            let (start, end) = tap.span(record_from, playhead);
                            let _ = reply.send(StoppedRecord {
                                session: tap.session,
                                start,
                                end,
                            });
                        }
                    }
                    Command::CollectPluginStates(reply) => {
                        // 状态块只能从混音线程里的实例导出；没建混音器就回一份空清单，
                        // 工程保留上一次存下来的状态，不丢音色。
                        let states = mixer
                            .as_mut()
                            .map(|mixer| mixer.collect_plugin_states())
                            .unwrap_or_default();
                        let _ = reply.send(states);
                    }
                    Command::SetAutomationWrite(lanes) => {
                        // 收笔的曲线补一个终点：手一直不动时，录制区间得靠它收住，
                        // 否则后面那段旧曲线会原样留着。
                        for lane in &write_armed {
                            if !lanes.contains(lane) {
                                recorder.finish(*lane, position);
                            }
                        }
                        write_armed = lanes;
                        if let Some(mixer) = mixer.as_mut() {
                            mixer.set_write_armed(&write_armed);
                        }
                    }
                    Command::RestartOutput {
                        producer: next,
                        device_rate: next_rate,
                        position: next_position,
                        resume,
                        ended,
                    } => {
                        let mut resume = resume;
                        if project_rate == next_rate {
                            resampler = None;
                        } else if device_rate != next_rate {
                            match StreamResampler::new(project_rate, next_rate, 2) {
                                Ok(next_resampler) => resampler = Some(next_resampler),
                                Err(error) => {
                                    store_error(&shared, &error);
                                    resume = false;
                                }
                            }
                        }
                        if let Some(resampler) = resampler.as_mut() {
                            resampler.reset();
                        }
                        device_rate = next_rate;
                        producer = next;
                        position = next_position;
                        if let Some(project) = &project {
                            position = position.min(project.length());
                            if let Some((start, end)) = loop_range
                                && (position < start || position >= end)
                            {
                                position = start;
                            }
                            mixer = Some(fresh_mixer(
                                project,
                                position,
                                &params,
                                &write_armed,
                                &meters,
                            ));
                        }
                        pending.clear();
                        shared.seek_to(frames_to_seconds(position, project_rate));
                        flush_and_wait(&shared);
                        shared.ended.store(ended, Ordering::Relaxed);
                        shared.paused.store(!resume, Ordering::Relaxed);
                    }
                }
                continue;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return,
        }

        // —— 2. 没工程 / 暂停时不生产 ——
        if project.is_none() || shared.paused.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        // —— 2.5 录音取样 ——
        // 输出缓冲满、暂时不混的时候也要把输入搬走：设备那边只有两秒余量，
        // 不搬就会开始丢样本。
        //
        // 监听信号只攒这一圈：这一圈要是没混成（缓冲满），丢掉的是几毫秒的
        // 监听声，录音本身不受影响——比让它越攒越旧好。
        heard.clear();
        if let Some(tap) = record.as_mut() {
            tap.pump(monitor_gain, &mut heard);
        }

        // —— 3. 缓冲够大就不再混 ——
        if producer.vacant_len() < BLOCK_FRAMES * 2 {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }

        // 该混的时候缓冲里连一整块都没有：设备已经在等我们了，这一圈算一次欠载。
        // 刚起步的第一块不算——那时候缓冲本来就是空的。
        if position > 0 && producer.occupied_len() < BLOCK_FRAMES {
            underruns.fetch_add(1, Ordering::Relaxed);
        }

        // —— 4. 混一块；末端截断，不能把选区后的样本带进这一圈 ——
        let block_frames = loop_range.map_or(BLOCK_FRAMES, |(_, end)| {
            end.saturating_sub(position).min(BLOCK_FRAMES as Frames) as usize
        });
        if block_frames == 0 {
            if let (Some((start, _)), Some(project)) = (loop_range, project.as_ref()) {
                position = start;
                mixer = Some(fresh_mixer(project, start, &params, &write_armed, &meters));
            }
            continue;
        }
        let Some(current) = mixer.as_mut() else {
            continue;
        };
        let block_start = position;
        if let Err(error) = current.mix(&mut mixed, block_frames) {
            store_error(&shared, &error);
            shared.paused.store(true, Ordering::Relaxed);
            continue;
        }
        position = current.position();
        // 这一块用到的参数值顺手记给自动化录制。采样在 `mix` 之后做：
        // 快照已经同步过，读到的是这一块真正生效的值。
        current.write_values(&mut write_scratch);
        for &(lane, value) in &write_scratch {
            recorder.record(lane, block_start, value);
        }

        // 软件监听叠在这一块上：限幅之后，所以自己夹一次量程。
        if !heard.is_empty() {
            monitor::mix_into(&mut mixed, &heard);
            heard.clear();
        }

        // —— 5. 工程率 → 设备率 ——
        if let Some(resampler) = resampler.as_mut() {
            resampler.process(&mixed, &mut pending);
        } else {
            pending.extend_from_slice(&mixed);
        }
        let written = producer.push_slice(&pending);
        pending.drain(..written);

        // 新一圈的解码器现在就备好；输出回调仍按连续样本时钟映射播放头。
        if let Some((start, end)) = loop_range
            && position >= end
            && let Some(project) = &project
        {
            position = start;
            mixer = Some(fresh_mixer(project, start, &params, &write_armed, &meters));
        }

        // —— 6. 到末尾就停住，等 UI 决定是重播还是不动 ——
        // 录音时不看末尾：过了工程结尾还要继续录，不然长过现有工程的素材永远录不进来。
        if let Some(project) = &project
            && loop_range.is_none()
            && record.is_none()
            && position >= project.length()
            && pending.is_empty()
        {
            shared.paused.store(true, Ordering::Relaxed);
            shared.ended.store(true, Ordering::Relaxed);
        }
    }
}

fn valid_loop(range: Option<(Frames, Frames)>, length: Frames) -> Option<(Frames, Frames)> {
    range.filter(|(start, end)| start < end && *end <= length)
}

/// 切换 take 前先按「已经听到」的位置对齐解码游标：混音线程原本跑在
/// 输出缓冲前面两秒，直接沿用会把新 take 放到两秒之后。
fn switch_take_position(shared: &Shared, project: &Project, project_rate: u32) -> Frames {
    seconds_to_frames(shared.position_seconds(), project_rate).min(project.length())
}

/// 等输出回调把旧缓冲淡出并倒干净；回调不响应时不能无限等，退回硬切。
fn wait_for_short_fade(shared: &Shared, epoch: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(50);
    while shared.short_fade_done() < epoch && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    shared.short_fade_done() >= epoch
}

/// 建混音器并把「正在写入」的曲线带上。
///
/// `Mixer::new` 本身不知道录制状态，漏了这一步新混音器会先回放一整块旧曲线，
/// 录下来的第一个点就成了曲线值而不是手的位置。
fn build_mixer(
    project: &Project,
    from: Frames,
    params: &Arc<ParamSnapshot>,
    armed: &[u64],
    meters: &MeterBank,
    readback: &Arc<AutoReadback>,
) -> Mixer {
    let mut mixer = Mixer::new(project, from, params.clone());
    mixer.set_write_armed(armed);
    // 表句柄由 `MeterBank` 保管，重建混音器只是重新挂一次，读数不会断。
    mixer.attach_meters(meters);
    // 自动化回放值同一个道理：句柄留在 `AutoReadback` 里，界面手里的引用不失效。
    mixer.attach_readback(readback.clone());
    mixer
}

/// 请求音频回调清空环形缓冲，并等它真的清完。
///
/// 和播放内核同一套机制：读指针只有回调能移动，解码侧只能「请求 + 等确认」。
fn flush_and_wait(shared: &Shared) {
    shared.flush.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_millis(150);
    while shared.flush.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn store_error(shared: &Shared, error: &anyhow::Error) {
    if let Ok(mut slot) = shared.failed.lock() {
        *slot = Some(format!("{error:#}"));
    }
}
