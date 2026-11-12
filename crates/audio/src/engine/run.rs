//! 解码线程主循环：收命令、解码、往环形缓冲里塞样本、判断播完。
//!
//! 这里是唯一同时碰队列、会话和缓冲区的地方。别的模块只提供零件，
//! 时序都在这个循环里。

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ringbuf::traits::{Observer as _, Producer as _};

use crate::output::OutputProducer;
use crate::state::Shared;

use super::queue::Queue;
use super::session::{
    Prepared, Session, build_resampler, build_stretch, prepare_session, start_session,
    start_session_seamless,
};
use super::{Command, Track};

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

/// 把解码游标挪到 `seconds`，并丢掉缓冲里压着的旧位置音频。
///
/// 手动 seek 与 A/B 重复共用这一条路径：缓冲里压着最多两秒的旧数据，不丢掉的话
/// 跳回去以后还要先听完它们，听起来像「按下去了没反应」。
fn seek_session(shared: &Shared, session: &mut Session, seconds: f64) -> bool {
    let seconds = seconds.max(0.0);
    match session.decoder.seek(Duration::from_secs_f64(seconds)) {
        Ok(()) => {
            if let Some(resampler) = session.resampler.as_mut() {
                resampler.reset();
            }
            if let Some(stretch) = session.stretch.as_mut() {
                stretch.reset();
            }
            session.finished = false;
            session.drain_deadline = None;
            session.pending.clear();
            shared.clear_error();
            shared.seek_to(seconds);
            flush_and_wait(shared);
            true
        }
        Err(error) => {
            // seek 失败不该静默地继续：用户听到的是「位置没动」，得知道为什么。
            shared.set_error(format!("跳转失败：{error:#}"));
            false
        }
    }
}

pub(super) fn decode_loop(
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    mut producer: OutputProducer,
    mut target_rate: u32,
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
                        // 换速度只重建伸缩器：重采样比例与速度无关，音调不会跟着变。
                        active.stretch = build_stretch(active.spec, speed);
                        // 缓冲里压着的还是旧速度的音频：倒掉并从当前位置重新对齐，
                        // 否则改完速度要先听完那两秒才生效，进度条还会和声音脱节。
                        let position = shared.position_seconds();
                        if active
                            .decoder
                            .seek(Duration::from_secs_f64(position))
                            .is_ok()
                        {
                            if let Some(stretch) = active.stretch.as_mut() {
                                stretch.reset();
                            }
                            active.pending.clear();
                            active.finished = false;
                            active.drain_deadline = None;
                            shared.seek_to(position);
                            flush_and_wait(&shared);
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
                            if let Some(stretch) = session.stretch.as_mut() {
                                stretch.reset();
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
                        seek_session(&shared, session, seconds);
                    }
                }
                Command::RestartOutput {
                    producer: next,
                    target_rate: next_rate,
                    position,
                    resume,
                    ended,
                } => {
                    prefetched = None;
                    target_rate = next_rate;
                    // 设备率变化后，预读会话和当前会话里的重采样器都不能继续用。
                    if session.is_none()
                        && resume
                        && let Some(track) = shared.track.lock().ok().and_then(|slot| slot.clone())
                    {
                        session = start_session(&shared, track, target_rate, speed);
                    }
                    let mut ready = true;
                    if let Some(active) = session.as_mut() {
                        match active
                            .decoder
                            .seek(Duration::from_secs_f64(position.max(0.0)))
                        {
                            Ok(()) => match build_resampler(active.spec, target_rate) {
                                Ok(resampler) => {
                                    active.resampler = resampler;
                                    active.stretch = build_stretch(active.spec, speed);
                                    active.pending.clear();
                                    active.finished = false;
                                    active.drain_deadline = None;
                                }
                                Err(error) => {
                                    shared.set_error(format!("重建输出重采样失败：{error:#}"));
                                    ready = false;
                                }
                            },
                            Err(error) => {
                                shared.set_error(format!("恢复播放位置失败：{error:#}"));
                                ready = false;
                            }
                        }
                    }
                    if !ready {
                        session = None;
                    }
                    producer = next;
                    shared.seek_to(position);
                    flush_and_wait(&shared);
                    shared
                        .ended
                        .store(ended, std::sync::atomic::Ordering::Relaxed);
                    shared
                        .paused
                        .store(!resume || !ready, std::sync::atomic::Ordering::Relaxed);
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

        // —— 2.5 A/B 重复：播到 B 就回到 A ——
        //
        // 在这里判而不是靠界面的定时器：解码线程几毫秒一轮，越过 B 的那点溢出
        // 听不出来，换成 80 ms 的界面刷新则会明显多放一截。缓冲里越过去的样本
        // 由 `seek_session` 的 flush 丢掉，所以听到的仍然是 A..B。
        if let Some((start, end)) = shared.ab_loop()
            && shared.position_seconds() >= end
            && !seek_session(&shared, active, start)
        {
            // 跳不回去就别再试：每轮都 seek 一次只会把错误刷屏。
            shared.set_ab_loop(None);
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
                // 先做时间伸缩（变速不变调），再重采样到设备采样率。
                let mut stretched = Vec::new();
                let input: &[f32] = match active.stretch.as_mut() {
                    Some(stretch) => {
                        stretch.push(&chunk, &mut stretched);
                        &stretched
                    }
                    None => &chunk,
                };
                if input.is_empty() {
                    // 伸缩器还在攒第一帧，这一轮没有可写的内容。
                    continue;
                }

                let mut out = Vec::with_capacity(input.len());
                match active.resampler.as_mut() {
                    Some(resampler) => resampler.process(input, &mut out),
                    None => out.extend_from_slice(input),
                }
                let written = producer.push_slice(&out);
                if written < out.len() {
                    active.pending.extend_from_slice(&out[written..]);
                }
            }
            Ok(None) => {
                // 伸缩器和重采样器里都可能还压着尾巴，按顺序都挤干净。
                let mut feed = Vec::new();
                if let Some(stretch) = active.stretch.as_mut() {
                    stretch.finish(&mut feed);
                }
                let mut out = Vec::new();
                match active.resampler.as_mut() {
                    Some(resampler) => {
                        if !feed.is_empty() {
                            resampler.process(&feed, &mut out);
                        }
                        resampler.finish(&mut out);
                    }
                    None => out = feed,
                }
                if !out.is_empty() {
                    let written = producer.push_slice(&out);
                    if written < out.len() {
                        active.pending.extend_from_slice(&out[written..]);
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
