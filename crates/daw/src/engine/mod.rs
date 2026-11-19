//! 混音与传输控制。
//!
//! 输出层直接复用播放内核的 cpal 封装：它只认一个「已经混好的 2 声道流」，
//! 完全不需要知道上游有几条轨。多轨的复杂度全部关在解码侧。

mod automation_write;
mod mixer;
mod monitor;
mod params;
mod preset;
mod record;
mod render;
mod run;
mod segments;
mod stems;

pub use automation_write::WritePoint;
pub use mixer::{MeterFrame, TrackLevel};
// `effect_param` 是界面与混音器共用的参数编号表，两边的魔数只能有一份。
pub use params::{ParamKey, ParamKind, ParamSnapshot, effect_param};
pub use preset::{CustomPreset, RenderPreset};
pub use record::{Punch, RecordSession, RecordedFile};
pub use render::{Dither, Normalize, RenderOptions, render, render_samples, render_wav};
pub use segments::{Segment, SegmentOptions, render_segments, segment_paths, segment_plan};
pub use stems::{StemOptions, render_stems};

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use anyhow::{Context, bail};
use ringbuf::traits::Consumer as _;

use ngy_audio_engine::input::{self, InputProducer};
use ngy_audio_engine::output::{self, OutputConfig, OutputMode, OutputProducer, OutputStream};
use ngy_audio_engine::state::Shared;

use crate::project::Project;
use crate::time::{Frames, seconds_to_frames};

use self::mixer::{AutoReadback, MeterBank};

/// 一次混多少帧。512@48k 约 10.7 ms，比设备回调的典型块略小，
/// 让环形缓冲始终有一点余量吸收解码抖动。
const BLOCK_FRAMES: usize = 512;

/// 混音块大小（帧）。诊断面板要显示它，也方便对照「把块调小就更容易欠载」。
pub const BLOCK_FRAMES_HINT: usize = BLOCK_FRAMES;

pub(super) enum Command {
    /// 工程发生变化（加轨、改增益、剪片段）。混音线程会重建所有流。
    /// 第二项为 `true` 时表示只换了 take：先做短淡化再切，避免输出缓冲里的旧波形咔一声。
    SetProject(Project, bool),
    Play,
    Pause,
    /// 定位到工程帧。
    Seek(Frames),
    /// 选区循环；区间使用工程帧，`None` 关闭。
    SetLoop(Option<(Frames, Frames)>),
    /// 正在写入自动化的曲线（自动化轨 id，空表示收笔）。
    SetAutomationWrite(Vec<u64>),
    /// 开始录音。会话与输入流一起交给混音线程：它负责把样本搬进队列。
    /// `punch` 限定只保留这个区间内的样本（`None` = 从按下那一刻一直录）。
    /// `loop_range` 有值时按圈折叠：一圈一段 take，彼此采样精确地接上。
    StartRecord {
        session: Box<RecordSession>,
        producer: InputProducer,
        punch: Option<Punch>,
        loop_range: Option<(Frames, Frames)>,
    },
    /// 停止录音，把会话与播放头起止一起交回来。
    StopRecord(Sender<StoppedRecord>),
    /// 存盘前把插件槽的状态块取回来（槽 id → base64）。
    /// 混音线程是插件实例的唯一持有者，界面不能直接去问插件。
    CollectPluginStates(Sender<Vec<(u64, String)>>),
    /// 替换失效的输出设备，并从已经听到的位置继续。
    RestartOutput {
        producer: OutputProducer,
        device_rate: u32,
        position: Frames,
        resume: bool,
        ended: bool,
    },
}

/// 混音线程交回来的录音：会话 + 这一趟切出来的每一段。
pub(super) struct StoppedRecord {
    pub(super) session: RecordSession,
    pub(super) parts: Vec<RecordedSpan>,
}

/// 一段录音在文件里的位置，以及它在时间线上的位置。
///
/// 循环录音的每一圈共用同一个文件：折叠之后各圈在文件里首尾相接，`offset` 是
/// 第几圈之前累计的帧数。普通录音只有一段，`offset` 恒为 0。
pub(super) struct RecordedSpan {
    pub(super) offset: Frames,
    pub(super) start: Frames,
    /// 这一段在文件里的帧数（= 片段长度）。
    pub(super) frames: Frames,
    /// 这一段**应该**有多长，用来提示「录缺了」。
    pub(super) played: Frames,
}

/// 一次录音的结果。循环录音时一次录音会交出多段，共用同一个文件。
pub struct RecordedTake {
    /// 落盘的临时 WAV，以及整个文件写进去多少帧（多圈时是各圈之和）。
    pub file: RecordedFile,
    /// 这一段在文件里的起点：普通录音是 0，循环录音的第 k 圈是前 k-1 圈之和。
    pub offset: Frames,
    /// 这一段的长度（帧）：片段在时间线上占多长。
    pub frames: Frames,
    /// 录进文件的第一帧对应的工程帧：登记片段就放在这里。
    ///
    /// 区间录音时它是区间开头，而不是按下录音时播放头的位置——中间那段预卷不进文件。
    /// 一帧都没写时退回按下录音时的位置。
    pub start: Frames,
    /// 这一段**应该**有多长：区间录音是区间长度，否则是播放头走过的距离。
    /// 和 `frames` 的差就是丢帧 / 时钟偏差，界面可以据此提示「比该有的短了 X ms」。
    pub played: Frames,
}

/// DAW 对外的唯一入口。UI 只跟它说话，不碰线程、环形缓冲与解码器。
pub struct DawEngine {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    /// 连续量参数：拖推子 / 声像走这里，不发 `SetProject`。
    params: Arc<ParamSnapshot>,
    /// 每轨 / 主总线的电平表。混音线程写，界面按自己的帧率读。
    meters: Arc<MeterBank>,
    /// 自动化这一块真正生效的值。同样是混音线程写、界面读。
    readback: Arc<AutoReadback>,
    /// 输出流必须在整个播放期间存活，drop 即停声。
    /// `None` 只在「正在换设备」的一瞬间存在：独占要求旧流先放掉。
    _stream: Option<OutputStream>,
    /// 请求的输出模式。独占打不开会回退共享，实际模式看 `config().mode`。
    mode: OutputMode,
    config: OutputConfig,
    project_rate: u32,
    /// 自动化录制点。混音线程写、UI 线程读，中间是无锁环形队列。
    writes: ringbuf::HeapCons<WritePoint>,
    /// 队列满了被丢掉的点数，给界面提示「录漏了」用。
    writes_dropped: Arc<AtomicU64>,
    /// 混音供不上设备的次数（环形缓冲见了底）。诊断面板读它判断「是不是这台机器跟不上」。
    underruns: Arc<AtomicU64>,
    /// 插件槽打不开 / 处理失败的原因。只在重建混音器时写一次，不是每块的通道。
    plugin_errors: Arc<Mutex<Vec<String>>>,
    /// 是否正在录音。输入流已经交给混音线程，这里只留一个状态位防重入。
    recording: bool,
    /// 混音线程把结束的录音会话从这里交回来。
    record_reply: Sender<StoppedRecord>,
    record_incoming: Receiver<StoppedRecord>,
}

impl DawEngine {
    /// 打开默认输出设备（共享模式）并启动混音线程。
    ///
    /// `project_rate` 是工程的采样率；设备和它不一致时，总线上再做一次整体重采样。
    pub fn new(project_rate: u32) -> anyhow::Result<Self> {
        Self::new_with_mode(project_rate, OutputMode::Shared)
    }

    /// 按指定输出模式打开设备。独占失败会自动回退共享，原因在 `config().note`。
    pub fn new_with_mode(project_rate: u32, mode: OutputMode) -> anyhow::Result<Self> {
        let project_rate = project_rate.max(1);
        let shared = Arc::new(Shared::new("默认设备".into()));
        let (stream, config, producer) = output::open_with(&shared, mode)?;
        shared.set_device(config.rate, config.channels, config.device.clone());
        // 没播放之前别让回调空转消费：先暂停，等第一次 Play 再打开。
        shared.paused.store(true, Ordering::Relaxed);

        let (commands, receiver) = channel();
        let worker_shared = shared.clone();
        let device_rate = config.rate;
        let params = Arc::new(ParamSnapshot::new());
        let meters = Arc::new(MeterBank::default());
        let readback = Arc::new(AutoReadback::default());
        let underruns = Arc::new(AtomicU64::new(0));
        let plugin_errors = Arc::new(Mutex::new(Vec::new()));
        let worker_ui = run::UiChannels {
            params: params.clone(),
            meters: meters.clone(),
            readback: readback.clone(),
            underruns: underruns.clone(),
            plugin_errors: plugin_errors.clone(),
        };
        // 值不变时每半秒落一个录制点：写模式手不动时，录制区间也要跟着往前走。
        let (recorder, writes, writes_dropped) =
            automation_write::channel(u64::from(project_rate) / 2);
        // 录音会话干完活从混音线程交回 UI 线程：写盘收尾在 UI 侧做，
        // 别让 `finish` 的 join 卡住正在出声音的那条线程。
        let (record_reply, record_incoming) = channel::<StoppedRecord>();
        std::thread::Builder::new()
            .name("daw-mix".into())
            .spawn(move || {
                run::mix_loop(
                    worker_shared,
                    receiver,
                    producer,
                    project_rate,
                    device_rate,
                    worker_ui,
                    recorder,
                )
            })
            .context("启动混音线程失败")?;

        Ok(Self {
            shared,
            commands,
            params,
            meters,
            readback,
            _stream: Some(stream),
            mode,
            config,
            project_rate,
            writes,
            writes_dropped,
            underruns,
            plugin_errors,
            recording: false,
            record_reply,
            record_incoming,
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
    /// 独占打不开不会报错 —— 会回退共享并在 `config().note` 里说明。
    pub fn set_output_mode(&mut self, mode: OutputMode) -> anyhow::Result<()> {
        self.mode = mode;
        self.reopen_output()
    }

    /// 重开默认输出设备，保留工程、循环区间、播放位置和暂停 / 结束状态。
    pub fn reopen_output(&mut self) -> anyhow::Result<()> {
        let position = seconds_to_frames(self.position_seconds(), self.project_rate);
        let resume = self.is_playing();
        let ended = self.ended();
        self.shared.paused.store(true, Ordering::Relaxed);
        // 先放掉旧流再开新的：独占模式下同一个设备容不下两条流，
        // 旧流还活着时新流会拿到「设备被占用」，界面就会看到一次假掉线。
        self._stream = None;
        let (stream, config, producer) = match output::open_with(&self.shared, self.mode) {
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
        self._stream = Some(stream);
        self.config = config;
        Ok(())
    }

    /// 把整份工程交给混音线程。只用于**结构变化**（加轨、剪片段、换效果），
    /// 混音器可能重建解码器；拖推子、画自动化这类连续量走下面的参数通道。
    pub fn set_project(&self, project: Project) {
        let _ = self.commands.send(Command::SetProject(project, false));
    }

    /// 切换当前 take：工程结构与 `set_project` 一样整份下发，但额外请求一次
    /// 5 ms 淡出 / 淡入，并把解码游标对齐到已经听到的位置。
    pub fn switch_take(&self, project: Project) {
        let _ = self.commands.send(Command::SetProject(project, true));
    }

    /// 拖推子：只更新快照，不重建混音器、不重开解码器。
    ///
    /// 松手后仍然建议发一次 `set_project`，让工程文件与撤销栈拿到最终值。
    pub fn set_track_gain(&self, track_id: u64, gain_db: f32) {
        self.params.set(ParamKey::track_gain(track_id), gain_db);
    }

    pub fn set_track_pan(&self, track_id: u64, pan: f32) {
        self.params.set(ParamKey::track_pan(track_id), pan);
    }

    /// 效果槽参数。`param` 由效果实现定义（M1-1 起接进来）。
    pub fn set_effect_param(&self, track_id: u64, slot_id: u64, param: u32, value: f32) {
        self.params
            .set(ParamKey::effect(track_id, slot_id, param), value);
    }

    /// 主推子。同样只走快照，不重建混音器。
    pub fn set_master_gain(&self, gain_db: f32) {
        self.params.set(ParamKey::master_gain(), gain_db);
    }

    pub fn set_master_effect_param(&self, slot_id: u64, param: u32, value: f32) {
        self.params
            .set(ParamKey::master_effect(slot_id, param), value);
    }

    /// 插件槽参数。`index` 是该槽 `plugin_params` 里的下标，不是插件自己的 id：
    /// 界面已经从参数表里拿到了位置，混音线程不必再按 id 查一遍。
    pub fn set_plugin_param(&self, track_id: u64, slot_id: u64, index: u32, value: f32) {
        self.params
            .set(ParamKey::plugin(track_id, slot_id, index), value);
    }

    pub fn set_master_plugin_param(&self, slot_id: u64, index: u32, value: f32) {
        self.params
            .set(ParamKey::master_plugin(slot_id, index), value);
    }

    /// 参数快照的当前版本，给诊断面板看「到底有没有写进去」。
    pub fn params_version(&self) -> u64 {
        self.params.version()
    }

    /// 读走这一帧的电平表读数。
    ///
    /// 读一次清零一次：界面按自己的帧率（30 Hz 左右）调，混音线程不等它。
    /// 暂停时返回的是一串 0，界面自己决定保持多久再落回去。
    pub fn take_meters(&self) -> MeterFrame {
        self.meters.take()
    }

    /// 这一刻真正生效的自动化值：曲线 id → 值。
    ///
    /// 界面用它把「推子 / 滑块显示的数」换成正在走的那个值。没在回放的曲线
    /// （模式为关、被写入接管、空曲线）不在结果里，界面据此回落到手动值。
    /// 读不清零：这是当前状态，不是增量。
    pub fn automation_values(&self) -> Vec<(u64, f32)> {
        self.readback.values()
    }

    /// 开始 / 停止录制这些自动化轨（传空表示收笔）。
    ///
    /// 只发一条结构命令：录制点在混音线程里按块采样，UI 不必逐个事件同步。
    /// 被接管的曲线在混音线程里暂停回放，参数跟着推子的手动值走。
    pub fn set_automation_write(&self, lanes: Vec<u64>) {
        let _ = self.commands.send(Command::SetAutomationWrite(lanes));
    }

    /// 取走已经录下的点。UI 线程定时调用，不阻塞混音线程。
    pub fn take_automation_writes(&mut self) -> Vec<WritePoint> {
        let mut points = Vec::new();
        while let Some(point) = self.writes.try_pop() {
            points.push(point);
        }
        points
    }

    /// 队列满时丢掉多少个点。非 0 说明这一趟录漏了，界面要如实提示。
    /// 混音供不上设备的累计次数。只增不减：诊断面板看的是「这一场会话里有没有掉过」。
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub fn automation_writes_dropped(&self) -> u64 {
        self.writes_dropped.load(Ordering::Relaxed)
    }

    /// 存盘前取一次插件状态块，只包含标脏的槽。
    ///
    /// 混音线程来不及回（没启动 / 卡住）就返回空，工程里保留上一次的状态，
    /// 不为了等插件把保存卡住。
    pub fn request_plugin_states(&self) -> Vec<(u64, String)> {
        let (reply, incoming) = channel();
        if self
            .commands
            .send(Command::CollectPluginStates(reply))
            .is_err()
        {
            return Vec::new();
        }
        incoming
            .recv_timeout(Duration::from_millis(100))
            .unwrap_or_default()
    }

    /// 当前混音器里打不开 / 已停用的插件槽原因，供界面点名提示。
    /// 工程照常播、槽照常直通，所以这里不用 `set_error` 把整条链路标成失败。
    pub fn plugin_errors(&self) -> Vec<String> {
        self.plugin_errors
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    /// 开始录音：打开默认输入设备，把样本写进 `path` 指向的 24 bit WAV。
    ///
    /// 建文件和开设备都在这里做，失败立刻返回给界面——录了三分钟才发现
    /// 麦克风没打开是最糟的体验。录音从当前播放头开始，并自动开始播放。
    ///
    /// `punch` 是只保留的区间（工程帧）：进场之前与出场之后的样本都不写盘，
    /// 文件第一帧就是区间开头。区间之外照常播放，方便跟着唱。
    ///
    /// `loop_range` 有值时按圈切：每一圈在文件里首尾相接，停下时交回多段 take。
    /// 这时 `punch` 不再生效——循环录音留的是「一圈」。
    pub fn start_recording(
        &mut self,
        track: u64,
        path: impl Into<PathBuf>,
        punch: Option<Punch>,
        loop_range: Option<(Frames, Frames)>,
    ) -> anyhow::Result<()> {
        if self.recording {
            bail!("已经在录音了");
        }
        let producer = input::open().context("打开输入设备失败")?;
        let session = RecordSession::start(track, path, self.project_rate)?;
        // `SendError` 里带着 `Command`（非 Sync），不能直接走 `context`。
        self.commands
            .send(Command::StartRecord {
                session: Box::new(session),
                producer,
                punch,
                loop_range,
            })
            .map_err(|_| anyhow::anyhow!("混音线程已经退出，无法开始录音"))?;
        self.recording = true;
        Ok(())
    }

    /// 停止录音，交出已经落盘的每一段（普通录音只有一段）。
    ///
    /// 长度以**实际写出**的帧为准，而不是播放头走了多远：磁盘偶尔跟不上时，
    /// 宁可片段短一点，也不要在时间线上凭空补一段没录到的声音。
    pub fn stop_recording(&mut self) -> anyhow::Result<Vec<RecordedTake>> {
        if !self.recording {
            bail!("没有在录音");
        }
        self.recording = false;
        self.commands
            .send(Command::StopRecord(self.record_reply.clone()))
            .map_err(|_| anyhow::anyhow!("混音线程已经退出，无法停止录音"))?;
        let stopped = self
            .record_incoming
            .recv_timeout(Duration::from_secs(1))
            .context("混音线程没有把录音交回来")?;
        let file = stopped.session.finish()?;
        Ok(stopped
            .parts
            .into_iter()
            .map(|part| RecordedTake {
                file: file.clone(),
                offset: part.offset,
                frames: part.frames,
                start: part.start,
                played: part.played,
            })
            .collect())
    }

    pub fn is_recording(&self) -> bool {
        self.recording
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

    /// 播放头的工程帧位置。界面点标记定位后用它复查「误差 0」。
    pub fn position_frames(&self) -> Frames {
        seconds_to_frames(self.position_seconds(), self.project_rate)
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
