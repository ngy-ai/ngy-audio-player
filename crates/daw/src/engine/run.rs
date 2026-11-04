//! 混音线程主循环：收命令、混一块、转成设备采样率、塞进环形缓冲。
//!
//! 和播放器的 `decode_loop` 结构一样，区别只在「一块」是由 [`Mixer`] 从多条轨
//! 叠加出来的，而不是从一个解码器顺序读出来的。

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ringbuf::traits::{Observer as _, Producer as _};

use ngy_audio_engine::output::OutputProducer;
use ngy_audio_engine::resample::StreamResampler;
use ngy_audio_engine::state::Shared;

use crate::project::Project;
use crate::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::mixer::Mixer;
use super::params::ParamSnapshot;
use super::{BLOCK_FRAMES, Command};

pub(super) fn mix_loop(
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    mut producer: OutputProducer,
    project_rate: u32,
    mut device_rate: u32,
    params: Arc<ParamSnapshot>,
) {
    let mut project: Option<Project> = None;
    let mut mixer: Option<Mixer> = None;
    let mut position: Frames = 0;
    let mut loop_range: Option<(Frames, Frames)> = None;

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
                    Command::SetProject(next) => {
                        // 结构没变就只更新增益 / 声像系数：拖滑块会连续发很多次，
                        // 每次都重建解码器会让声音一顿一顿。
                        let updated = mixer.as_mut().is_some_and(|mixer| mixer.update_from(&next));
                        if !updated {
                            // 工程变短时把播放头夹回范围内，否则会停在时间线之外。
                            position = position.min(next.length());
                            mixer = Some(Mixer::new(&next, position, params.clone()));
                        }
                        let valid = valid_loop(loop_range, next.length());
                        if valid != loop_range {
                            loop_range = valid;
                            shared.set_loop_range(None);
                        }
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
                                mixer = Some(Mixer::new(project, start, params.clone()));
                            } else if mixer.is_none() {
                                mixer = Some(Mixer::new(project, position, params.clone()));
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
                        // 解码游标已经超前，只能重建。之后可以改成回退而不是重开文件。
                        if let Some(project) = &project {
                            mixer = Some(Mixer::new(project, position, params.clone()));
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
                            mixer = Some(Mixer::new(project, position, params.clone()));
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
                            mixer = Some(Mixer::new(project, position, params.clone()));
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
                            mixer = Some(Mixer::new(project, position, params.clone()));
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

        // —— 3. 缓冲够大就不再混 ——
        if producer.vacant_len() < BLOCK_FRAMES * 2 {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }

        // —— 4. 混一块；末端截断，不能把选区后的样本带进这一圈 ——
        let block_frames = loop_range.map_or(BLOCK_FRAMES, |(_, end)| {
            end.saturating_sub(position).min(BLOCK_FRAMES as Frames) as usize
        });
        if block_frames == 0 {
            if let (Some((start, _)), Some(project)) = (loop_range, project.as_ref()) {
                position = start;
                mixer = Some(Mixer::new(project, start, params.clone()));
            }
            continue;
        }
        let Some(current) = mixer.as_mut() else {
            continue;
        };
        if let Err(error) = current.mix(&mut mixed, block_frames) {
            store_error(&shared, &error);
            shared.paused.store(true, Ordering::Relaxed);
            continue;
        }
        position = current.position();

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
            mixer = Some(Mixer::new(project, start, params.clone()));
        }

        // —— 6. 到末尾就停住，等 UI 决定是重播还是不动 ——
        if let Some(project) = &project
            && loop_range.is_none()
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
