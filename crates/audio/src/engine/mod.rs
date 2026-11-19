//! 播放引擎：UI 只跟 `Player` 说话，不碰线程、缓冲与状态机。
//!
//! 拆成三块：
//!
//! * [`Player`] 与命令通道（本文件）—— 对外的唯一入口；
//! * [`queue`] —— 曲目顺序、随机、循环；
//! * [`session`] —— 解码器 / 重采样器的生命周期；
//! * [`run`] —— 解码线程主循环，把上面几块串起来。

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use anyhow::Context;

use crate::decode;
use crate::meta::TrackMeta;
use crate::output::{self, OutputConfig, OutputMode, OutputProducer, OutputStream};
use crate::state::{PlaybackState, QueueMode, Shared, Snapshot};

mod queue;
mod run;
mod session;

/// 队列里的一首曲子。UI 可以在 `TrackMeta` 还没读完标签时先塞占位进来。
///
/// 分轨曲目的路径相同，靠 [`TrackMeta::window`] 与别的曲目区分。
pub type Track = Arc<TrackMeta>;

/// 两首曲目是不是同一个。CUE 分轨的路径一样，只看路径会把整张碟当成一首。
pub fn same_track(a: &TrackMeta, b: &TrackMeta) -> bool {
    a.path == b.path && a.window == b.window
}

pub(super) enum Command {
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
    /// 输出设备掉线或默认设备切换后，替换回调及其环形缓冲。
    RestartOutput {
        producer: OutputProducer,
        target_rate: u32,
        position: f64,
        resume: bool,
        ended: bool,
    },
    /// 清空当前曲目。
    Stop,
}

pub struct Player {
    shared: Arc<Shared>,
    command_tx: Sender<Command>,
    /// 输出流必须在整个播放期间存活，drop 即停声。
    /// `None` 只在「正在换设备」的一瞬间存在：独占要求旧流先放掉。
    _stream: Option<OutputStream>,
    /// 请求的输出模式。独占打不开时会回退共享，实际模式看 `config().mode`。
    mode: OutputMode,
    config: OutputConfig,
}

impl Player {
    /// 打开默认输出设备（共享模式）并启动解码线程。
    pub fn new() -> anyhow::Result<Self> {
        Self::new_with_mode(OutputMode::Shared)
    }

    /// 按指定输出模式打开设备。独占失败会自动回退共享，原因在 `config().note`。
    pub fn new_with_mode(mode: OutputMode) -> anyhow::Result<Self> {
        let shared = Arc::new(Shared::new("默认设备".into()));
        let (stream, config, producer) = output::open_with(&shared, mode)?;
        shared.set_device(config.rate, config.channels, config.device.clone());

        let (command_tx, command_rx) = channel();
        let worker_shared = shared.clone();
        let target_rate = config.rate;
        std::thread::Builder::new()
            .name("audio-decode".into())
            .spawn(move || run::decode_loop(worker_shared, command_rx, producer, target_rate))
            .context("启动解码线程失败")?;

        Ok(Self {
            shared,
            command_tx,
            _stream: Some(stream),
            mode,
            config,
        })
    }

    pub fn config(&self) -> &OutputConfig {
        &self.config
    }

    /// 请求的输出模式（可能因独占失败而回退；实际模式看 `config().mode`）。
    pub fn output_mode(&self) -> OutputMode {
        self.mode
    }

    pub fn take_output_error(&self) -> Option<String> {
        self.shared.take_output_error()
    }

    /// 切换输出模式：按新模式重开设备，位置与播放状态都保留。
    ///
    /// 独占打不开不会报错 —— 会回退共享并在 `config().note` 里说明，界面照实显示。
    pub fn set_output_mode(&mut self, mode: OutputMode) -> anyhow::Result<()> {
        self.mode = mode;
        self.reopen_output()
    }

    /// 重开默认输出设备，保留队列、效果参数和当前位置；是否继续播放由故障前状态决定。
    pub fn reopen_output(&mut self) -> anyhow::Result<()> {
        let snapshot = self.shared.snapshot();
        let position = snapshot.position;
        let resume = matches!(
            snapshot.state,
            PlaybackState::Playing | PlaybackState::Loading
        );
        self.shared
            .paused
            .store(true, std::sync::atomic::Ordering::Relaxed);
        // 先放掉旧流再开新的：独占模式下同一个设备容不下两条流，
        // 旧流还活着时新流会拿到「设备被占用」，界面就会看到一次假掉线。
        self._stream = None;
        let (stream, config, producer) = match output::open_with(&self.shared, self.mode) {
            Ok(opened) => opened,
            Err(error) => {
                self.shared
                    .paused
                    .store(!resume, std::sync::atomic::Ordering::Relaxed);
                return Err(error);
            }
        };
        self.shared
            .set_device(config.rate, config.channels, config.device.clone());
        if let Err(error) = self.command_tx.send(Command::RestartOutput {
            producer,
            target_rate: config.rate,
            position,
            resume,
            ended: snapshot.state == PlaybackState::Ended,
        }) {
            self.shared
                .paused
                .store(!resume, std::sync::atomic::Ordering::Relaxed);
            return Err(anyhow::anyhow!("解码线程已经退出，无法恢复输出：{error}"));
        }
        self._stream = Some(stream);
        self.config = config;
        Ok(())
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

    /// A/B 重复：把 `start..end`（秒）当循环区间，播到 B 就从 A 重来；`None` 关闭。
    ///
    /// 只写共享原子量，不经过解码线程：它每轮都会读一次，区间立刻生效。
    pub fn set_ab_loop(&self, range: Option<(f64, f64)>) {
        self.shared.set_ab_loop(range);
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
