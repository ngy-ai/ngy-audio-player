//! 混音与传输控制。
//!
//! 输出层直接复用播放内核的 cpal 封装：它只认一个「已经混好的 2 声道流」，
//! 完全不需要知道上游有几条轨。多轨的复杂度全部关在解码侧。

mod mixer;
mod render;
mod run;

pub use render::{Normalize, RenderOptions, render, render_wav};

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Sender, channel};

use anyhow::Context;

use ngy_audio_engine::output::{self, OutputConfig, OutputProducer};
use ngy_audio_engine::state::Shared;

use crate::project::Project;
use crate::time::{Frames, seconds_to_frames};

/// 一次混多少帧。512@48k 约 10.7 ms，比设备回调的典型块略小，
/// 让环形缓冲始终有一点余量吸收解码抖动。
const BLOCK_FRAMES: usize = 512;

pub(super) enum Command {
    /// 工程发生变化（加轨、改增益、剪片段）。混音线程会重建所有流。
    SetProject(Project),
    Play,
    Pause,
    /// 定位到工程帧。
    Seek(Frames),
    /// 选区循环；区间使用工程帧，`None` 关闭。
    SetLoop(Option<(Frames, Frames)>),
    /// 替换失效的输出设备，并从已经听到的位置继续。
    RestartOutput {
        producer: OutputProducer,
        device_rate: u32,
        position: Frames,
        resume: bool,
        ended: bool,
    },
}

/// DAW 对外的唯一入口。UI 只跟它说话，不碰线程、环形缓冲与解码器。
pub struct DawEngine {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    /// cpal 的 stream 必须在整个播放期间存活，drop 即停声。
    _stream: cpal::Stream,
    config: OutputConfig,
    project_rate: u32,
}

impl DawEngine {
    /// 打开默认输出设备并启动混音线程。
    ///
    /// `project_rate` 是工程的采样率；设备和它不一致时，总线上再做一次整体重采样。
    pub fn new(project_rate: u32) -> anyhow::Result<Self> {
        let project_rate = project_rate.max(1);
        let shared = Arc::new(Shared::new("默认设备".into()));
        let (stream, config, producer) = output::open(&shared)?;
        shared.set_device(config.rate, config.channels, config.device.clone());
        // 没播放之前别让回调空转消费：先暂停，等第一次 Play 再打开。
        shared.paused.store(true, Ordering::Relaxed);

        let (commands, receiver) = channel();
        let worker_shared = shared.clone();
        let device_rate = config.rate;
        std::thread::Builder::new()
            .name("daw-mix".into())
            .spawn(move || {
                run::mix_loop(worker_shared, receiver, producer, project_rate, device_rate)
            })
            .context("启动混音线程失败")?;

        Ok(Self {
            shared,
            commands,
            _stream: stream,
            config,
            project_rate,
        })
    }

    pub fn config(&self) -> &OutputConfig {
        &self.config
    }

    pub fn take_output_error(&self) -> Option<String> {
        self.shared.take_output_error()
    }

    /// 重开默认输出设备，保留工程、循环区间、播放位置和暂停 / 结束状态。
    pub fn reopen_output(&mut self) -> anyhow::Result<()> {
        let position = seconds_to_frames(self.position_seconds(), self.project_rate);
        let resume = self.is_playing();
        let ended = self.ended();
        self.shared.paused.store(true, Ordering::Relaxed);
        let (stream, config, producer) = match output::open(&self.shared) {
            Ok(opened) => opened,
            Err(error) => {
                self.shared.paused.store(!resume, Ordering::Relaxed);
                return Err(error);
            }
        };
        self.shared
            .set_device(config.rate, config.channels, config.device.clone());
        if let Err(error) = self.commands.send(Command::RestartOutput {
            producer,
            device_rate: config.rate,
            position,
            resume,
            ended,
        }) {
            self.shared.paused.store(!resume, Ordering::Relaxed);
            return Err(anyhow::anyhow!("混音线程已经退出，无法恢复输出：{error}"));
        }
        self._stream = stream;
        self.config = config;
        Ok(())
    }

    /// 把整份工程交给混音线程。改动频繁时会有小断点，切片一的取舍：
    /// 先保证正确，之后再换成增量更新。
    pub fn set_project(&self, project: Project) {
        let _ = self.commands.send(Command::SetProject(project));
    }

    pub fn play(&self) {
        let _ = self.commands.send(Command::Play);
    }

    pub fn pause(&self) {
        let _ = self.commands.send(Command::Pause);
    }

    pub fn toggle(&self) {
        if self.is_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek(&self, frames: Frames) {
        let _ = self.commands.send(Command::Seek(frames));
    }

    /// 设置选区循环；`None` 回到整份工程的顺序播放。
    pub fn set_loop(&self, range: Option<(Frames, Frames)>) {
        let _ = self.commands.send(Command::SetLoop(range));
    }

    /// 播放头位置（工程秒）。这是「已经听到」的位置，不是解码线程提前产出的位置。
    pub fn position_seconds(&self) -> f64 {
        self.shared.position_seconds()
    }

    pub fn is_playing(&self) -> bool {
        self.shared.active.load(Ordering::Relaxed) && !self.shared.paused.load(Ordering::Relaxed)
    }

    pub fn ended(&self) -> bool {
        self.shared.ended.load(Ordering::Relaxed)
    }

    pub fn error(&self) -> Option<String> {
        self.shared.failed.lock().ok().and_then(|slot| slot.clone())
    }

    pub fn clear_error(&self) {
        if let Ok(mut slot) = self.shared.failed.lock() {
            *slot = None;
        }
    }
}
