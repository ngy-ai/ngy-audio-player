//! 视图的状态与生命周期：构造一次，之后靠 [`PlayerView::tick`] 跟着引擎走。

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

use ngy_audio_engine::engine::same_track;
use ngy_audio_engine::export::BitDepth;
use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::spectral::EditSet;
use ngy_audio_engine::{PlaybackState, Player, Snapshot};
use ngy_daw::engine::{DawEngine, Normalize};
use ngy_daw::project::Project;
use ngy_daw::time::{Frames, frames_to_seconds};

use crate::instance;
use crate::shell;
use crate::ui::spectrum::Spectrum;

use super::lyrics::Lyrics;
use super::mixer::{MeterDisplay, MixerParam, MixerSliders};
use super::project_recovery::RecoveryStore;
use super::queue::{PlayMode, Playlist, SortKey};
use super::seek::{SEEK_SETTLE_TIMEOUT, seek_target, snapshot_can_seek, value_value};
use super::settings::{initial_shell_status, library_path, read_setting};
use super::spectral::SpectralPanel;
use super::timeline::{DEFAULT_ZOOM, ViewMode};
use super::timeline_edit::TrackSliders;
use super::timeline_export::RenderJob;

/// 定时刷新间隔。频谱要跳得顺，但也没必要每帧算 FFT。
const TICK: Duration = Duration::from_millis(80);
/// 混音器展开时用的刷新间隔。电平表 30 Hz 左右就能连续，再快只是白烧 CPU。
const METER_TICK: Duration = Duration::from_millis(33);
/// 频谱柱数量。
pub(super) const SPECTRUM_BANDS: usize = 44;

pub struct PlayerView {
    pub(super) player: Option<Player>,
    pub(super) device_error: Option<String>,
    /// 哪些引擎需要重开输出，以及下一轮重试 / 默认设备轮询的时间。
    pub(super) player_recovery: bool,
    pub(super) daw_recovery: bool,
    pub(super) device_retry_at: Option<Instant>,
    pub(super) device_probe_at: Instant,

    pub(super) playlists: Vec<Playlist>,
    /// 当前显示的列表下标，始终指向 `playlists` 里的有效项。
    pub(super) active: usize,
    /// 正在播放的曲目。用路径而不是下标记录：重排 / 删除曲目后依然指得准。
    pub(super) playing: Option<Arc<TrackMeta>>,
    pub(super) next_playlist_id: u64,
    pub(super) snapshot: Option<Snapshot>,

    pub(super) progress: Entity<SliderState>,
    pub(super) volume: Entity<SliderState>,
    /// 用户正在拖进度条：此时不要用播放位置覆盖滑块。
    pub(super) scrubbing: bool,
    /// 刚发出的 seek 目标与时间。引擎走位之前别让进度条先弹回旧位置。
    pub(super) seek_pending: Option<(f64, Instant)>,

    pub(super) spectrum: Spectrum,
    pub(super) levels: Vec<f32>,
    /// 与 `levels` 同长度：每根柱子的峰值保持线。
    pub(super) peaks: Vec<f32>,

    pub(super) cover: Option<Arc<RenderImage>>,
    pub(super) cover_for: Option<PathBuf>,

    /// 当前曲目的歌词。没有旁挂文件、解析失败或没在播时都是 `None`。
    pub(super) lyrics: Option<Lyrics>,
    /// 已经为哪首曲目找过歌词（去重键，见 `queue::track_key`）。
    pub(super) lyrics_for: Option<String>,
    /// 高亮的歌词行；`None` 表示前奏或没有时间轴。
    pub(super) lyric_line: Option<usize>,
    pub(super) lyrics_scroll: ScrollHandle,
    /// 歌词加载序号：异步读文件回来时用来丢弃过期的结果。
    pub(super) lyrics_seq: u64,

    /// 播放方式：随机 / 列表循环 / 单曲循环 / 顺序播放，一个按钮循环切换。
    pub(super) play_mode: PlayMode,
    /// 全局播放列表：真正送进引擎的就是这一份，和当前歌单解耦。
    ///
    /// 歌单是曲库，翻歌单不该换掉正在听的东西；只有「播放全部」、点某一行、
    /// 「添加全部至播放列表」和打开外部音频会动它。
    pub(super) queue: Vec<Arc<TrackMeta>>,
    /// 当前歌单里可见的行：存的是 `tracks` 的下标，按显示顺序。
    pub(super) view: Vec<usize>,
    /// 批量操作时选中的真实下标；`None` 表示没在多选模式里。
    pub(super) batch: Option<BTreeSet<usize>>,
    /// 右侧的播放列表抽屉开着没有。底部那排的队列按钮切换它。
    pub(super) queue_open: bool,
    /// 播放列表抽屉的滚动位置。`uniform_list` 自己不画滚动条，抽屉另画一根。
    pub(super) queue_scroll: UniformListScrollHandle,
    /// 曲目表的排序方式与方向。表头点击时改这两个字段。
    pub(super) sort: SortKey,
    pub(super) sort_desc: bool,
    /// 右侧是不是正在显示「正在播放」面板。点左下角的当前曲目切换。
    pub(super) now_playing_open: bool,
    /// 列表内搜索的关键字。空表示不过滤。
    pub(super) query: String,
    pub(super) has_ffmpeg: bool,
    pub(super) dark: bool,
    /// 一次性提示（例如「这个格式需要 ffmpeg」），过几秒自动消失。
    pub(super) notice: Option<(String, Instant)>,
    /// 已经打开的原生对话框标题：连点会叠出多个窗口，重复点击只把已有窗口提到前台。
    pub(super) dialog_open: Option<&'static str>,
    /// 系统里的默认播放器状态。非 Windows 恒为 `Unsupported`，界面上不显示入口。
    pub(super) shell_status: shell::Status,
    /// 启动时自动维护文件关联（登记过才会动手），存在 `settings.txt` 里。
    pub(super) auto_maintain: bool,
    /// 是否按曲目自带的 ReplayGain 标签校正音量。
    pub(super) replay_gain: bool,
    /// 播放速度（1.0 = 原速）。变速会让音调跟着变。
    pub(super) speed: f32,
    /// A/B 重复的两个点（秒）。两侧都设好且 B 在 A 之后才真的循环。
    pub(super) ab_start: Option<f64>,
    pub(super) ab_end: Option<f64>,
    /// 播放列表保存位置；`None` 表示这次运行不持久化（单元测试）。
    pub(super) library_path: Option<PathBuf>,
    /// 正在跑的格式转换。对话框关掉后任务还在，完成后由 `tick` 报一声。
    pub(super) convert_job: Option<Arc<super::convert::Job>>,
    pub(super) focus: FocusHandle,
    /// 当前键位表。改键后直接替换这个字段即可生效，键盘事件每拍都来查它。
    pub(super) keymap: super::keymap::KeyMap,
    /// 零交叉吸附候选：后台扫描写，拖动路径只读。
    pub(super) snap_crossings: super::timeline_snap::CrossingCache,
    /// 下次补扫零交叉的时刻，约一秒一次，避免每拍都遍历工程。
    pub(super) next_crossing_check: Instant,

    /// 当前展示的是播放列表还是多轨时间线。
    pub(super) mode: ViewMode,
    /// 频谱修复面板。切进频谱视图时创建，切走就丢掉（后台分析也随之取消）。
    pub(super) spectral: Option<Entity<SpectralPanel>>,
    /// 各曲目的频谱修复结果，按最近使用排序。关掉面板再打开时接着上次改。
    pub(super) spectral_edits: Vec<(String, EditSet)>,
    /// 正在试听频谱修复结果的副本。切回原曲靠它把列表和位置接回去。
    pub(super) preview: Option<PreviewState>,
    /// 时间线的输出与混音。只有进时间线视图时才创建，切回去就放掉。
    pub(super) daw: Option<DawEngine>,
    pub(super) project: Project,
    pub(super) project_path: Option<PathBuf>,
    pub(super) project_dirty: bool,
    pub(super) project_revision: u64,
    pub(super) autosaved_revision: u64,
    pub(super) autosave_at: Option<Instant>,
    pub(super) recovery: Option<RecoveryStore>,
    pub(super) pending_recovery: Option<Project>,
    pub(super) timeline_zoom: f32,
    /// 时间线拖拽的落点（轨道行内像素）。
    ///
    /// 必须存在视图上：时间线每 80ms 重绘一次，放在 `render_track_row` 里的局部
    /// `Rc<Cell>` 会被重建，松手时读到的是初始值，拖动就白拖了。
    pub(super) timeline_drop_x: Rc<Cell<f32>>,
    /// 淡化落点。`None` 表示这次拖拽还没收到过移动事件。
    pub(super) timeline_fade_x: Rc<Cell<Option<f32>>>,
    /// 时间线里的一次性提示（保存结果、加轨失败等）。
    pub(super) daw_notice: Option<(String, Instant)>,
    /// 正在跑的工程导出。`None` 表示没有导出在跑。
    pub(super) render_job: Option<RenderJob>,
    /// 正在跑的素材收集。`None` 表示没有收集在跑。
    pub(super) collect_job: Option<super::collect::CollectJob>,
    /// 扫描到的 CLAP 插件清单与扫描状态。启动时读缓存，显式扫描才重扫。
    pub(super) plugin_catalog: super::plugin_scan::PluginCatalog,
    /// 正在录音的那条轨。`None` 表示没在录。
    pub(super) record_track: Option<u64>,
    /// 录音预备轨：按录音键时直接录进这条，不再新建。`None` = 每次新建。
    pub(super) record_armed: Option<u64>,
    /// 循环录音时这一圈的对齐起点（选区开头）。`None` = 用引擎报的真实起点。
    pub(super) record_aligned_start: Option<Frames>,
    /// 区间录音开关：开着时只保留标尺选区那一段。
    pub(super) punch_enabled: bool,
    /// 这一趟录音的区间（工程帧）。`None` = 从按下那一刻一直录。
    pub(super) record_punch: Option<(Frames, Frames)>,
    /// 这一趟录音是不是新建了一条轨：一帧都没录到时要把这条空轨收掉。
    pub(super) record_new_track: bool,
    /// 上次录音被中断时留下的现场。启动时读一次，恢复或丢弃后清空。
    pub(super) pending_take: Option<super::record_recovery::PendingTake>,
    /// 录音标记文件的位置。`None` 表示不落标记（单元测试里避免写进真实配置目录）。
    pub(super) take_marker: Option<PathBuf>,
    /// 上一拍读到的播放头位置，用来认「循环绕回去了」。
    pub(super) last_playhead: Option<f64>,
    /// 标尺上拖出来的导出 / 循环区间（工程帧）。`None` 表示整条时间线。
    pub(super) export_range: Option<(Frames, Frames)>,
    /// 是否把当前选区作为 DAW 的循环播放范围。
    pub(super) loop_selection: bool,
    /// 鼠标拖动期间只在界面改区间，松手后再一次性同步给混音线程。
    pub(super) loop_sync_pending: bool,
    /// 导出时的归一化方式。存进设置，下次启动沿用。
    pub(super) export_normalize: Normalize,
    /// WAV 导出的位深。同样存进设置。
    pub(super) export_depth: BitDepth,
    /// AAC / Opus 的编码码率（kbps）。同样存进设置。
    pub(super) export_bitrate: u16,
    /// 分段导出是否包含第一个标记之前的头部。
    pub(super) export_segment_head: bool,
    /// 导出预设。只在导出时覆盖选项，不改工程。
    pub(super) render_preset: ngy_daw::engine::RenderPreset,
    /// 分轨导出：每条音频轨各写一个文件，而不是混成一份。
    pub(super) export_stems: bool,
    /// 分轨要不要连带下游总线与主链。关着是「推子后、发送前、不含总线」。
    pub(super) stem_include_bus: bool,
    /// 时间线上拖动片段时是否吸附到标记 / 片段边界 / 播放头 / 整秒。
    pub(super) timeline_snap: bool,
    /// 导出量化时的抖动档位。
    pub(super) export_dither: ngy_daw::engine::Dither,
    /// 上一次成功导出的文件，用来「定位」。
    pub(super) last_export: Option<PathBuf>,
    /// 框选的按下点（窗口横坐标）。拖拽要越过阈值才开始，只能在下按时记。
    pub(super) range_anchor: Option<f32>,
    /// 撤销 / 重做栈：存整份工程快照。工程只有几 KB，比维护编辑命令表省事得多。
    pub(super) undo: Vec<Project>,
    pub(super) redo: Vec<Project>,
    /// 正在录进曲线的推子动作。`None` 表示没在录。
    pub(super) automation_write: Option<super::automation_write::WriteSession>,
    /// 展开了自动化子轨道的轨道 id。折叠时不清空其他字段，选中与滚动都保留。
    pub(super) automation_open: HashSet<u64>,
    /// 当前选中的自动化点：曲线 id + 点在排序后 `points` 里的下标。
    pub(super) automation_selected: Option<(u64, usize)>,
    /// 子轨道上右键时的命中结果，给上下文菜单用（菜单项在绘制时就固定了，
    /// 只能靠这个字段把「点的是哪个点」带到分发那一刻）。
    pub(super) automation_context: Option<(u64, usize)>,
    /// 当前选中的标记 id。删除 / 重命名以它为目标。
    pub(super) selected_marker: Option<u64>,
    /// 标记带上右键的位置（工程帧），给「在此处加标记」用。
    pub(super) marker_context_frame: Option<Frames>,
    /// 时间线的横向滚动位置。
    pub(super) timeline_scroll: ScrollHandle,
    /// 时间线的纵向滚动位置。左右两列放在同一个滚动容器里，所以一个句柄就够。
    pub(super) timeline_vscroll: ScrollHandle,
    /// 每轨的增益 / 声像滑块。轨道增删时同步，切进时间线时补齐。
    pub(super) track_sliders: HashMap<u64, TrackSliders>,

    /// 混音器面板是否展开。
    pub(super) mixer_open: bool,
    /// 混音器里每轨的推子 / 声像。和轨道头那一套分开建：两处同时可见，
    /// 共用同一个 `Entity` 会让滑块的悬停 / 拖动状态互相干扰。
    pub(super) mixer_sliders: HashMap<u64, MixerSliders>,
    /// 主推子。主总线没有声像，只有这一条。
    pub(super) mixer_master_gain: Option<Entity<SliderState>>,
    /// 正在拖的混音器控件。一次拖动只压一步撤销，松手才清。
    pub(super) mixer_drag: Option<(u64, MixerParam)>,
    /// 正在拖的效果槽参数（槽 id, 参数编号, 是否开了自动化录制）。
    /// 第三项决定松手时的撤销快照从哪儿来：录制压过就不再重复压。
    pub(super) slot_param_drag: Option<(u64, u32, bool)>,
    /// 混音器的横向滚动位置。
    pub(super) mixer_scroll: ScrollHandle,
    /// 混音器每轨 / 主总线的电平表显示状态（峰值、保持、削波）。
    pub(super) mixer_meter: MeterDisplay,
    /// 自动化这一块真正生效的值：曲线 id → 值。混音线程写、`tick` 读回来。
    ///
    /// 界面不去碰曲线求值：被写入接管的曲线这一块由手上的推子说话，
    /// 自己算会显示一个没在用的数。
    pub(super) mixer_auto: HashMap<u64, f32>,
    /// 常驻 tick 的间隔。混音器展开时缩短到 30 Hz 左右，让电平表跟得上；
    /// 由 `tick` 自己写，异步循环每次醒来读一次。
    pub(super) tick_span: Rc<Cell<Duration>>,
}

/// 一次频谱试听的现场。
///
/// 试听是把修复结果渲染成临时 WAV 再交给播放器放的：这样位置和时长都与原曲
/// 一致，也不用改引擎的解码链路。代价是播放队列会被这一首顶掉，所以要把原来
/// 那首和播放位置记下来，退出试听时接回去。
pub(super) struct PreviewState {
    /// 临时 WAV，退出试听时删掉。
    pub path: PathBuf,
    pub original: Arc<TrackMeta>,
    pub position: f64,
}

impl PlayerView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 没有声卡也要能开界面看列表、读标签，否则用户连问题在哪都看不到。
        let (player, device_error) = match Player::new() {
            Ok(player) => (Some(player), None),
            Err(error) => {
                eprintln!("[audio] 打开输出设备失败: {error:#}");
                (
                    None,
                    Some(format!(
                        "没有可用的音频输出设备：{error:#}。接入设备后会自动重试。"
                    )),
                )
            }
        };

        // 进度条固定 0..1，用「已播比例」而不是绝对秒数：
        // 这样换歌时不用去改滑块的 max，少一处会不同步的状态。
        //
        // step 必须远小于 1：滑动组件会把值四舍五入到 step 的整数倍。默认的 1.0
        // 在 0..1 区间上只会得到 0 或 1 —— 拖到一半也会直接被吸到开头 / 结尾。
        let progress = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.001)
                .default_value(0.0)
        });
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.001)
                .default_value(0.8)
        });

        // 进度条：拖动过程中只更新数字，松手才真的 seek —— 边拖边 seek 会让
        // 解码线程反复重启，反而卡顿。
        cx.subscribe_in(
            &progress,
            window,
            |this, _, event: &SliderEvent, window, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(value) => (value_value(value), false),
                    SliderEvent::Release(value) => (value_value(value), true),
                };
                let Some(ratio) = value else { return };
                if this.mode == ViewMode::Timeline {
                    let duration =
                        frames_to_seconds(this.project.length(), this.project.sample_rate);
                    if duration <= 0.0 || this.daw.is_none() {
                        this.scrubbing = false;
                        this.seek_pending = None;
                        return;
                    }
                    let target = if ratio.is_finite() {
                        (ratio as f64 * duration).clamp(0.0, duration)
                    } else {
                        0.0
                    };
                    if released {
                        this.daw_seek_to(target, cx);
                    } else {
                        // 只预览，不发命令；松手才重建各轨解码器。
                        this.scrubbing = true;
                        this.seek_pending = Some((target, Instant::now()));
                        cx.notify();
                    }
                    return;
                }
                // 没有在播的曲目、或者时长还没出来时，滑块本来就该是灰的；
                // 这里再守一道，免得叠在上面的键盘 / 无障碍操作把它拨出个假位置。
                if !this.can_seek() {
                    this.scrubbing = false;
                    return;
                }
                let duration = this
                    .snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.duration)
                    .unwrap_or(0.0);
                if released {
                    this.scrubbing = false;
                    let target = seek_target(ratio, duration);
                    if let Some(player) = &this.player {
                        player.seek(target);
                    }
                    // 解码线程处理命令要几十毫秒；这期间 tick 读到的还是旧位置，
                    // 不钉住的话进度条会先弹回去再跳过来。
                    this.seek_pending = Some((target, Instant::now()));
                    if let Some(snapshot) = &mut this.snapshot {
                        snapshot.position = target;
                    }
                } else {
                    this.scrubbing = true;
                    if let Some(snapshot) = &mut this.snapshot {
                        snapshot.position = ratio as f64 * duration;
                    }
                }
                let _ = window;
                cx.notify();
            },
        )
        .detach();

        cx.subscribe_in(&volume, window, |this, _, event: &SliderEvent, _, cx| {
            let value = match event {
                SliderEvent::Change(value) | SliderEvent::Release(value) => value_value(value),
            };
            if let (Some(value), Some(player)) = (value, &this.player) {
                player.set_volume(value);
                cx.notify();
            }
        })
        .detach();

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );

        let player_recovery = player.is_none();
        let now = Instant::now();
        let recovery = RecoveryStore::system();
        let mut pending_recovery = None;
        let mut recovery_notice = None;
        if let Some(store) = &recovery {
            match store.load() {
                Ok(Some(project)) => {
                    pending_recovery = Some(project);
                    recovery_notice = Some((
                        "发现上次未保存的工程副本，请到多轨视图选择恢复或丢弃".into(),
                        now,
                    ));
                }
                Ok(None) => {}
                Err(error) => {
                    recovery_notice =
                        Some((format!("恢复副本读取失败：{error:#}；原文件已保留"), now));
                }
            }
        }
        let take_marker = super::record_recovery::marker_path();
        let pending_take = super::record_recovery::startup_pending_take(take_marker.clone());
        // 启动时只读缓存，不扫盘：插件的 init 可能卡住，不该拖慢开窗口。
        let mut plugin_catalog = super::plugin_scan::PluginCatalog::system();
        plugin_catalog.load();
        let mut this = Self {
            player,
            device_error,
            player_recovery,
            daw_recovery: false,
            device_retry_at: player_recovery.then_some(now),
            device_probe_at: now + Duration::from_secs(1),
            playlists: vec![Playlist::new(1, "歌单 1".into())],
            active: 0,
            playing: None,
            // 编号只增不减：删掉「歌单 2」再新建，不会冒出一个同名的歌单。
            next_playlist_id: 2,
            snapshot: None,
            progress,
            volume,
            scrubbing: false,
            seek_pending: None,
            spectrum: Spectrum::new(SPECTRUM_BANDS),
            levels: vec![0.0; SPECTRUM_BANDS],
            peaks: vec![0.0; SPECTRUM_BANDS],
            cover: None,
            cover_for: None,
            lyrics: None,
            lyrics_for: None,
            lyric_line: None,
            lyrics_scroll: ScrollHandle::new(),
            lyrics_seq: 0,
            play_mode: PlayMode::All,
            queue: Vec::new(),
            view: Vec::new(),
            batch: None,
            queue_open: false,
            queue_scroll: UniformListScrollHandle::new(),
            sort: SortKey::Manual,
            sort_desc: false,
            now_playing_open: false,
            query: String::new(),
            has_ffmpeg: ngy_audio_engine::has_ffmpeg(),
            dark,
            notice: recovery_notice,
            dialog_open: None,
            library_path: library_path(),
            convert_job: None,
            shell_status: initial_shell_status(),
            auto_maintain: read_setting("auto-maintain").is_none_or(|value| value != "0"),
            replay_gain: read_setting("replay-gain").is_none_or(|value| value != "0"),
            speed: read_setting("speed")
                .and_then(|value| value.parse::<f32>().ok())
                .map(|speed| speed.clamp(0.25, 4.0))
                .unwrap_or(1.0),
            ab_start: None,
            ab_end: None,
            focus,
            mode: ViewMode::Player,
            spectral: None,
            spectral_edits: Vec::new(),
            preview: None,
            daw: None,
            project: Project::new("未命名工程", Project::default_rate()),
            project_path: None,
            project_dirty: false,
            project_revision: 0,
            autosaved_revision: 0,
            autosave_at: None,
            recovery,
            pending_recovery,
            timeline_zoom: DEFAULT_ZOOM,
            timeline_drop_x: Rc::new(Cell::new(0.0)),
            timeline_fade_x: Rc::new(Cell::new(None)),
            daw_notice: pending_take.as_ref().map(|_| {
                (
                    "发现上次被打断的录音，已录部分可在多轨视图接回".to_string(),
                    now,
                )
            }),
            render_job: None,
            collect_job: None,
            plugin_catalog,
            keymap: super::keymap::load_keymap(),
            snap_crossings: Default::default(),
            next_crossing_check: Instant::now(),
            record_track: None,
            record_armed: None,
            record_aligned_start: None,
            punch_enabled: false,
            record_punch: None,
            record_new_track: false,
            pending_take,
            take_marker,
            last_playhead: None,
            export_range: None,
            loop_selection: false,
            loop_sync_pending: false,
            export_normalize: super::timeline_export::saved_normalize(),
            export_depth: super::timeline_export::saved_depth(),
            export_bitrate: super::timeline_export::saved_bitrate(),
            export_segment_head: super::timeline_export::saved_segment_head(),
            render_preset: super::timeline_export::saved_preset(),
            export_stems: super::timeline_export::saved_stems(),
            stem_include_bus: super::timeline_export::saved_stem_bus(),
            // 吸附默认开：绝大多数拖动都该对齐，关掉要走菜单。
            timeline_snap: super::settings::read_setting("daw.snap").as_deref() != Some("0"),
            export_dither: super::timeline_export::saved_dither(),
            last_export: None,
            range_anchor: None,
            undo: Vec::new(),
            redo: Vec::new(),
            automation_write: None,
            automation_open: HashSet::new(),
            automation_selected: None,
            automation_context: None,
            selected_marker: None,
            marker_context_frame: None,
            timeline_scroll: ScrollHandle::new(),
            timeline_vscroll: ScrollHandle::new(),
            track_sliders: HashMap::new(),
            mixer_open: false,
            mixer_sliders: HashMap::new(),
            mixer_master_gain: None,
            mixer_drag: None,
            slot_param_drag: None,
            mixer_scroll: ScrollHandle::new(),
            mixer_meter: MeterDisplay::default(),
            mixer_auto: HashMap::new(),
            tick_span: Rc::new(Cell::new(TICK)),
        };

        // 设置是在构造完之后才读到的，这里把开关同步给引擎。
        if let Some(player) = &this.player {
            player.set_replay_gain(this.replay_gain);
            player.set_speed(this.speed);
            super::effects::restore_fx(player);
        }

        // 程序被挪过位置（换了构建产物目录）之后，注册表里写的还是旧路径：
        // 那样双击音频文件什么都不会发生，比没登记更难查。
        if let Some(Err(error)) = this.auto_maintain.then(shell::maintain) {
            eprintln!("[shell] 维护文件关联失败: {error:#}");
        }

        // 上次退出时的播放列表先回来。
        this.restore_library(cx);

        // 双击文件 / 资源管理器交来的参数（`ngy-audio-player a.mp3 b.flac`）：
        // 只进播放列表，不进「我的歌单」，并立刻播放新来的第一首。
        let args = instance::launch_files();
        if !args.is_empty() {
            this.open_external(args, window, cx);
        }

        // 用户去系统设置里改完默认程序、再切回来时，按钮上的状态要跟着变。
        // Windows 不会通知我们「关联变了」，只能靠窗口激活回调补读一次。
        cx.observe_window_activation(window, |this, _window, cx| {
            if cfg!(test) {
                return;
            }
            let status = shell::status();
            if status != this.shell_status {
                this.shell_status = status;
                cx.notify();
            }
        })
        .detach();

        // 唯一一个常驻任务：定时读引擎状态、推动进度条、喂频谱。
        // 默认 80ms 一次：比一帧慢，但足够让进度条与柱子看起来是连续的；
        // 混音器展开时 `tick` 会把间隔压到 [`METER_TICK`]。
        let span = this.tick_span.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(span.get()).await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        this
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 下一拍什么时候来，由当前界面决定：混音器开着就要跟电平表。
        let metering = self.mixer_open && self.mode == ViewMode::Timeline;
        self.tick_span.set(if metering { METER_TICK } else { TICK });
        // 转换在后台跑，跟播放无关：先看它有没有结束，别被下面的提前返回挡住。
        self.poll_conversion(cx);
        // 零交叉候选按秒级节奏补扫：解码在后台线程，拖动时只读缓存。
        if Instant::now() >= self.next_crossing_check {
            self.next_crossing_check = Instant::now() + Duration::from_secs(1);
            self.refresh_snap_crossings(cx);
        }
        // 输出错误与默认设备变化都在这里收口，播放列表和时间线共用恢复入口。
        self.recover_devices(cx);
        self.autosave_project();
        self.poll_plugin_scan(cx);
        // 导出进度同样是后台线程写的原子量，只能在这一拍读；导出期间每帧重画一次
        // 工具条上的百分比，代价可以忽略。
        if self.render_job.is_some() || self.collect_job.is_some() {
            cx.notify();
        }
        // 频谱面板的画布尺寸与分析进度都是异步来的，只能靠这一拍去问。
        if self.mode == ViewMode::Spectral {
            self.poll_spectral(cx);
        }

        // 后来又双击了文件：新进程没有开窗口，而是把文件转交到这里。先开文件、
        // 再把窗口提到前台 —— 用户刚做完的动作用户应该马上看见。
        let forwarded = instance::take_requests();
        if !forwarded.is_empty() {
            window.activate_window();
            // 一个请求一批文件：分批打开才不会把两次打开的先后顺序打乱。
            for paths in forwarded {
                if paths.is_empty() {
                    continue;
                }
                self.open_external(paths, window, cx);
            }
        }

        // 时间线不需要播放器那套快照：位置直接从 `DawEngine` 读，
        // 这里只要定期把界面推一帧，让播放头跟着走。
        if self.mode == ViewMode::Timeline {
            // 自动化写入：写模式的起停与已录点的合并都靠这一拍。
            self.tick_automation_write(cx);
            // 电平表与自动化回放值同理：收起混音器就完全不读，别让混音线程陪着界面跑。
            if self.mixer_open {
                self.tick_mixer_meters(cx);
                self.tick_mixer_automation();
            }
            // 录音中的每一拍：区间到点收尾，循环录音则每绕回选区封一圈。
            self.tick_record(
                self.daw
                    .as_ref()
                    .map(|engine| engine.position_seconds())
                    .unwrap_or(0.0),
                window,
                cx,
            );
            // 底部进度条也跟当前视图走，别停在播放列表的旧位置上。
            if !self.scrubbing {
                let rate = self.project.sample_rate;
                let total = frames_to_seconds(self.project.length(), rate);
                let mut head = self
                    .daw
                    .as_ref()
                    .map(|engine| engine.position_seconds())
                    .unwrap_or(0.0);
                // 与播放器一样，等混音线程真正落到目标附近再交回真实位置。
                if let Some((target, at)) = self.seek_pending {
                    if (head - target).abs() < 0.25 || at.elapsed() > SEEK_SETTLE_TIMEOUT {
                        self.seek_pending = None;
                    } else {
                        head = target;
                    }
                }
                let ratio = if total > 0.0 {
                    (head / total).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.progress.update(cx, |state, cx| {
                    state.set_value(ratio as f32, window, cx);
                });
            }
            cx.notify();
            return;
        }

        let Some(player) = &self.player else {
            return;
        };
        let mut snapshot = player.snapshot();

        // seek 命令发出后，引擎要不了一两百毫秒才会把新位置写回来。在这之前
        // 位置还停在原处：照实显示会让进度条先弹回去、再跳过来，看起来像「拖了没生效」。
        if let Some((target, at)) = self.seek_pending {
            if (snapshot.position - target).abs() < 0.25 || at.elapsed() > SEEK_SETTLE_TIMEOUT {
                self.seek_pending = None;
            } else {
                snapshot.position = target;
            }
        }

        // 标签探测在后台跑，可能比 Load 命令先完成而被引擎丢掉；时长一直为 0
        // 时补一次，别让进度条永远没有比例（拖到头会变成 seek 回 0）。
        if snapshot.duration <= 0.0
            && let Some(track) = self
                .current_index()
                .and_then(|index| self.active_tracks().get(index))
            && track.duration.is_some()
        {
            player.refresh_metadata(track.clone());
        }

        // 频谱：有声音才算，静音时让柱子自己落下去。
        let previous_levels = self.levels.clone();
        let samples = player.spectrum();
        if samples.is_empty() {
            self.levels = self.spectrum.silence().to_vec();
        } else {
            self.levels = self.spectrum.update(&samples).to_vec();
        }
        self.peaks = self.spectrum.peaks().to_vec();
        let levels_changed = previous_levels != self.levels;

        // 歌词高亮跟着播放位置走；只有换了行才需要重绘与滚动。
        let lyric_line = self.lyric_line;
        self.follow_lyrics(snapshot.position);
        let lyric_moved = self.lyric_line != lyric_line;

        // 进度滑块：用户没在拖的时候才跟随播放位置。
        if !self.scrubbing {
            let ratio = if snapshot.duration > 0.0 {
                (snapshot.position / snapshot.duration).clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.progress.update(cx, |state, cx| {
                state.set_value(ratio as f32, window, cx);
            });
        }

        // 引擎说在播哪一首就显示哪一首：自动切歌、上一首 / 下一首、点行播放
        // 最后都落到这里。UI 不再自己算下一首，只跟着引擎的权威结果走。
        let playing = snapshot.track.clone();
        let switched = match (&playing, &self.playing) {
            (Some(track), Some(current)) => !same_track(current, track),
            (Some(_), None) => true,
            _ => false,
        };
        if switched && let Some(track) = playing {
            self.playing = Some(track.clone());
            // A/B 点是「这一首」上的位置，换歌之后不该继续切新歌。
            self.reset_ab_loop();
            self.load_cover(&track, cx);
            // 换歌就换歌词：同名 .lrc 自动读，没有就显示空状态。
            self.open_lyrics(&track, cx);
            self.progress.update(cx, |state, cx| {
                state.set_value(0.0, window, cx);
            });
        }

        // 暂停 / 播完 / 空闲时位置不再变化，没必要每 80ms 重建整棵元素树：
        // 列表越长，这次 notify 越贵。播放中照常每 tick 刷新（进度条 + 频谱）。
        let quiet = matches!(
            snapshot.state,
            PlaybackState::Idle | PlaybackState::Paused | PlaybackState::Ended
        );
        let moved = self.snapshot.as_ref().is_none_or(|old| {
            old.state != snapshot.state
                || old.queue_index != snapshot.queue_index
                || old.error != snapshot.error
                || (old.position - snapshot.position).abs() > 0.01
                || (old.duration - snapshot.duration).abs() > 0.01
                || (old.volume - snapshot.volume).abs() > 0.001
        });

        self.snapshot = Some(snapshot);
        if !quiet || moved || levels_changed || lyric_moved {
            cx.notify();
        }
    }

    pub(super) fn active_tracks(&self) -> &[Arc<TrackMeta>] {
        self.playlists
            .get(self.active)
            .map(|playlist| playlist.tracks.as_slice())
            .unwrap_or(&[])
    }

    /// 正在播放的曲目在当前列表里的位置。不在当前列表（例如刚切到别的列表）就是 `None`。
    pub(super) fn current_index(&self) -> Option<usize> {
        let playing = self.playing.as_ref()?;
        self.active_tracks()
            .iter()
            .position(|track| same_track(track, playing))
    }

    /// 进度条能不能拖动：得真有一首曲子装进了解码器，而且知道总时长。
    ///
    /// 播完（`Ended`）仍算「可以拖」：引擎会把会话重新开起来，用户拖着回到中间
    /// 是合理操作。`Idle` / `Loading` / `Failed` 时没得可 seek，直接把滑块置灰。
    pub(super) fn can_seek(&self) -> bool {
        snapshot_can_seek(self.snapshot.as_ref())
    }
}
