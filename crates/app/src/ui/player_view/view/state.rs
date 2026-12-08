//! 视图的字段清单、拍间隔常量，以及试听现场的记账结构。
//!
//! 这里只有数据与类型：怎么把它们建起来看 `init`，怎么查看 `query`。

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputState;
use gpui_kit::component::slider::SliderState;
use gpui_kit::*;

use ngy_audio_engine::export::BitDepth;
use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::output::OutputMode;
use ngy_audio_engine::spectral::EditSet;
use ngy_audio_engine::{Player, Snapshot};
use ngy_daw::engine::{DawEngine, Dither, Normalize, RenderPreset};
use ngy_daw::project::Project;
use ngy_daw::time::Frames;

use crate::shell;
use crate::ui::spectrum::Spectrum;

use super::super::automation_write::WriteSession;
use super::super::collect::CollectJob;
use super::super::convert::Job;
use super::super::desktop_lyrics::DesktopLyrics;
use super::super::keymap::KeyMap;
use super::super::lyrics::Lyrics;
use super::super::mixer::{MeterDisplay, MixerParam, MixerSliders};
use super::super::plugin_scan::PluginCatalog;
use super::super::project_recovery::RecoveryStore;
use super::super::queue::{PlayMode, Playlist, SortKey};
use super::super::record_recovery::PendingTake;
use super::super::spectral::SpectralPanel;
use super::super::timeline::ViewMode;
use super::super::timeline_edit::TrackSliders;
use super::super::timeline_export::RenderJob;
use super::super::timeline_snap::CrossingCache;

/// 定时刷新间隔。频谱要跳得顺，但也没必要每帧算 FFT。
pub(in crate::ui::player_view) const TICK: Duration = Duration::from_millis(80);
/// 混音器展开时用的刷新间隔。电平表 30 Hz 左右就能连续，再快只是白烧 CPU。
pub(in crate::ui::player_view) const METER_TICK: Duration = Duration::from_millis(33);
/// 频谱柱数量。
pub(super) const SPECTRUM_BANDS: usize = 44;

pub struct PlayerView {
    pub(in crate::ui::player_view) player: Option<Player>,
    pub(in crate::ui::player_view) device_error: Option<String>,
    /// 哪些引擎需要重开输出，以及下一轮重试 / 默认设备轮询的时间。
    pub(in crate::ui::player_view) player_recovery: bool,
    pub(in crate::ui::player_view) daw_recovery: bool,
    pub(in crate::ui::player_view) device_retry_at: Option<Instant>,
    pub(in crate::ui::player_view) device_probe_at: Instant,

    pub(in crate::ui::player_view) playlists: Vec<Playlist>,
    /// 当前显示的列表下标，始终指向 `playlists` 里的有效项。
    pub(in crate::ui::player_view) active: usize,
    /// 正在播放的曲目。用路径而不是下标记录：重排 / 删除曲目后依然指得准。
    pub(in crate::ui::player_view) playing: Option<Arc<TrackMeta>>,
    pub(in crate::ui::player_view) next_playlist_id: u64,
    pub(in crate::ui::player_view) snapshot: Option<Snapshot>,

    pub(in crate::ui::player_view) progress: Entity<SliderState>,
    pub(in crate::ui::player_view) volume: Entity<SliderState>,
    /// 用户正在拖进度条：此时不要用播放位置覆盖滑块。
    pub(in crate::ui::player_view) scrubbing: bool,
    /// 刚发出的 seek 目标与时间。引擎走位之前别让进度条先弹回旧位置。
    pub(in crate::ui::player_view) seek_pending: Option<(f64, Instant)>,

    pub(in crate::ui::player_view) spectrum: Spectrum,
    pub(in crate::ui::player_view) levels: Vec<f32>,
    /// 与 `levels` 同长度：每根柱子的峰值保持线。
    pub(in crate::ui::player_view) peaks: Vec<f32>,

    pub(in crate::ui::player_view) cover: Option<Arc<RenderImage>>,
    pub(in crate::ui::player_view) cover_for: Option<PathBuf>,

    /// 当前曲目的歌词。没有旁挂文件、解析失败或没在播时都是 `None`。
    pub(in crate::ui::player_view) lyrics: Option<Lyrics>,
    /// 已经为哪首曲目找过歌词（去重键，见 `queue::track_key`）。
    pub(in crate::ui::player_view) lyrics_for: Option<String>,
    /// 高亮的歌词行；`None` 表示前奏或没有时间轴。
    pub(in crate::ui::player_view) lyric_line: Option<usize>,
    pub(in crate::ui::player_view) lyrics_scroll: ScrollHandle,
    /// 歌词加载序号：异步读文件回来时用来丢弃过期的结果。
    pub(in crate::ui::player_view) lyrics_seq: u64,
    /// 桌面歌词那个置顶小窗的内容。`None` 表示没开。
    pub(in crate::ui::player_view) desktop_lyrics: Option<Entity<DesktopLyrics>>,
    /// 它的窗口句柄。关窗要靠它，底栏按钮的亮灯也看它。
    pub(in crate::ui::player_view) desktop_lyrics_window: Option<AnyWindowHandle>,

    /// 播放方式：随机 / 列表循环 / 单曲循环 / 顺序播放，一个按钮循环切换。
    pub(in crate::ui::player_view) play_mode: PlayMode,
    /// 全局播放列表：真正送进引擎的就是这一份，和当前歌单解耦。
    ///
    /// 歌单是曲库，翻歌单不该换掉正在听的东西；只有「播放全部」、点某一行、
    /// 「添加全部至播放列表」和打开外部音频会动它。
    pub(in crate::ui::player_view) queue: Vec<Arc<TrackMeta>>,
    /// 当前歌单里可见的行：存的是 `tracks` 的下标，按显示顺序。
    pub(in crate::ui::player_view) view: Vec<usize>,
    /// 批量操作时选中的真实下标；`None` 表示没在多选模式里。
    pub(in crate::ui::player_view) batch: Option<BTreeSet<usize>>,
    /// 右侧的播放列表抽屉开着没有。底部那排的队列按钮切换它。
    pub(in crate::ui::player_view) queue_open: bool,
    /// 播放列表抽屉的滚动位置。`uniform_list` 自己不画滚动条，抽屉另画一根。
    pub(in crate::ui::player_view) queue_scroll: UniformListScrollHandle,
    /// 曲目表的排序方式与方向。表头点击时改这两个字段。
    pub(in crate::ui::player_view) sort: SortKey,
    pub(in crate::ui::player_view) sort_desc: bool,
    /// 右侧是不是正在显示「正在播放」面板。点左下角的当前曲目切换。
    pub(in crate::ui::player_view) now_playing_open: bool,
    /// 列表内搜索的关键字。空表示不过滤。
    pub(in crate::ui::player_view) query: String,
    /// 歌单头部常驻的搜索框。改动即时写回 `query`，不经对话框。
    pub(in crate::ui::player_view) search_input: Entity<InputState>,
    pub(in crate::ui::player_view) has_ffmpeg: bool,
    pub(in crate::ui::player_view) dark: bool,
    /// 一次性提示（例如「这个格式需要 ffmpeg」），过几秒自动消失。
    pub(in crate::ui::player_view) notice: Option<(String, Instant)>,
    /// 已经打开的原生对话框标题：连点会叠出多个窗口，重复点击只把已有窗口提到前台。
    pub(in crate::ui::player_view) dialog_open: Option<&'static str>,
    /// 系统里的默认播放器状态。非 Windows 恒为 `Unsupported`，界面上不显示入口。
    pub(in crate::ui::player_view) shell_status: shell::Status,
    /// 启动时自动维护文件关联（登记过才会动手），存在 `settings.txt` 里。
    pub(in crate::ui::player_view) auto_maintain: bool,
    /// 是否按曲目自带的 ReplayGain 标签校正音量。
    pub(in crate::ui::player_view) replay_gain: bool,
    /// 播放速度（1.0 = 原速）。变速会让音调跟着变。
    pub(in crate::ui::player_view) speed: f32,
    /// A/B 重复的两个点（秒）。两侧都设好且 B 在 A 之后才真的循环。
    pub(in crate::ui::player_view) ab_start: Option<f64>,
    pub(in crate::ui::player_view) ab_end: Option<f64>,
    /// 播放列表保存位置；`None` 表示这次运行不持久化（单元测试）。
    pub(in crate::ui::player_view) library_path: Option<PathBuf>,
    /// 正在跑的格式转换。对话框关掉后任务还在，完成后由 `tick` 报一声。
    pub(in crate::ui::player_view) convert_job: Option<Arc<Job>>,
    pub(in crate::ui::player_view) focus: FocusHandle,
    /// 当前键位表。改键后直接替换这个字段即可生效，键盘事件每拍都来查它。
    pub(in crate::ui::player_view) keymap: KeyMap,
    /// 零交叉吸附候选：后台扫描写，拖动路径只读。
    pub(in crate::ui::player_view) snap_crossings: CrossingCache,
    /// 下次补扫零交叉的时刻，约一秒一次，避免每拍都遍历工程。
    pub(in crate::ui::player_view) next_crossing_check: Instant,

    /// 当前展示的是播放列表还是多轨时间线。
    pub(in crate::ui::player_view) mode: ViewMode,
    /// 频谱修复面板。切进频谱视图时创建，切走就丢掉（后台分析也随之取消）。
    pub(in crate::ui::player_view) spectral: Option<Entity<SpectralPanel>>,
    /// 各曲目的频谱修复结果，按最近使用排序。关掉面板再打开时接着上次改。
    pub(in crate::ui::player_view) spectral_edits: Vec<(String, EditSet)>,
    /// 正在试听频谱修复结果的副本。切回原曲靠它把列表和位置接回去。
    pub(in crate::ui::player_view) preview: Option<PreviewState>,
    /// 时间线的输出与混音。只有进时间线视图时才创建，切回去就放掉。
    pub(in crate::ui::player_view) daw: Option<DawEngine>,
    pub(in crate::ui::player_view) project: Project,
    pub(in crate::ui::player_view) project_path: Option<PathBuf>,
    pub(in crate::ui::player_view) project_dirty: bool,
    pub(in crate::ui::player_view) project_revision: u64,
    pub(in crate::ui::player_view) autosaved_revision: u64,
    pub(in crate::ui::player_view) autosave_at: Option<Instant>,
    pub(in crate::ui::player_view) recovery: Option<RecoveryStore>,
    pub(in crate::ui::player_view) pending_recovery: Option<Project>,
    pub(in crate::ui::player_view) timeline_zoom: f32,
    /// 时间线拖拽的落点（轨道行内像素）。
    ///
    /// 必须存在视图上：时间线每 80ms 重绘一次，放在 `render_track_row` 里的局部
    /// `Rc<Cell>` 会被重建，松手时读到的是初始值，拖动就白拖了。
    pub(in crate::ui::player_view) timeline_drop_x: Rc<Cell<f32>>,
    /// 淡化落点。`None` 表示这次拖拽还没收到过移动事件。
    pub(in crate::ui::player_view) timeline_fade_x: Rc<Cell<Option<f32>>>,
    /// 时间线里的一次性提示（保存结果、加轨失败等）。
    pub(in crate::ui::player_view) daw_notice: Option<(String, Instant)>,
    /// 正在跑的工程导出。`None` 表示没有导出在跑。
    pub(in crate::ui::player_view) render_job: Option<RenderJob>,
    /// 正在跑的素材收集。`None` 表示没有收集在跑。
    pub(in crate::ui::player_view) collect_job: Option<CollectJob>,
    /// 扫描到的 CLAP 插件清单与扫描状态。启动时读缓存，显式扫描才重扫。
    pub(in crate::ui::player_view) plugin_catalog: PluginCatalog,
    /// 正在录音的那条轨。`None` 表示没在录。
    pub(in crate::ui::player_view) record_track: Option<u64>,
    /// 录音预备轨：按录音键时直接录进这条，不再新建。`None` = 每次新建。
    pub(in crate::ui::player_view) record_armed: Option<u64>,
    /// 区间录音开关：开着时只保留标尺选区那一段。
    pub(in crate::ui::player_view) punch_enabled: bool,
    /// 这一趟录音的区间（工程帧）。`None` = 从按下那一刻一直录。
    pub(in crate::ui::player_view) record_punch: Option<(Frames, Frames)>,
    /// 这一趟录音是不是新建了一条轨：一帧都没录到时要把这条空轨收掉。
    pub(in crate::ui::player_view) record_new_track: bool,
    /// 上次录音被中断时留下的现场。启动时读一次，恢复或丢弃后清空。
    pub(in crate::ui::player_view) pending_take: Option<PendingTake>,
    /// 录音标记文件的位置。`None` 表示不落标记（单元测试里避免写进真实配置目录）。
    pub(in crate::ui::player_view) take_marker: Option<PathBuf>,
    /// 标尺上拖出来的导出 / 循环区间（工程帧）。`None` 表示整条时间线。
    pub(in crate::ui::player_view) export_range: Option<(Frames, Frames)>,
    /// 是否把当前选区作为 DAW 的循环播放范围。
    pub(in crate::ui::player_view) loop_selection: bool,
    /// 鼠标拖动期间只在界面改区间，松手后再一次性同步给混音线程。
    pub(in crate::ui::player_view) loop_sync_pending: bool,
    /// 导出时的归一化方式。存进设置，下次启动沿用。
    pub(in crate::ui::player_view) export_normalize: Normalize,
    /// WAV 导出的位深。同样存进设置。
    pub(in crate::ui::player_view) export_depth: BitDepth,
    /// AAC / Opus 的编码码率（kbps）。同样存进设置。
    pub(in crate::ui::player_view) export_bitrate: u16,
    /// 分段导出是否包含第一个标记之前的头部。
    pub(in crate::ui::player_view) export_segment_head: bool,
    /// 导出预设。只在导出时覆盖选项，不改工程。
    pub(in crate::ui::player_view) render_preset: RenderPreset,
    /// 分轨导出：每条音频轨各写一个文件，而不是混成一份。
    pub(in crate::ui::player_view) export_stems: bool,
    /// 分轨要不要连带下游总线与主链。关着是「推子后、发送前、不含总线」。
    pub(in crate::ui::player_view) stem_include_bus: bool,
    /// 时间线上拖动片段时是否吸附到标记 / 片段边界 / 播放头 / 整秒。
    pub(in crate::ui::player_view) timeline_snap: bool,
    /// 请求的输出模式（独占 / 共享）。实际用的模式看引擎的 `config().mode`：
    /// 独占打不开会回退共享，界面照实显示原因。
    pub(in crate::ui::player_view) output_mode: OutputMode,
    /// 导出量化时的抖动档位。
    pub(in crate::ui::player_view) export_dither: Dither,
    /// 上一次成功导出的文件，用来「定位」。
    pub(in crate::ui::player_view) last_export: Option<PathBuf>,
    /// 框选的按下点（窗口横坐标）。拖拽要越过阈值才开始，只能在下按时记。
    pub(in crate::ui::player_view) range_anchor: Option<f32>,
    /// 撤销 / 重做栈：存整份工程快照。工程只有几 KB，比维护编辑命令表省事得多。
    pub(in crate::ui::player_view) undo: Vec<Project>,
    pub(in crate::ui::player_view) redo: Vec<Project>,
    /// 正在录进曲线的推子动作。`None` 表示没在录。
    pub(in crate::ui::player_view) automation_write: Option<WriteSession>,
    /// 展开了自动化子轨道的轨道 id。折叠时不清空其他字段，选中与滚动都保留。
    pub(in crate::ui::player_view) automation_open: HashSet<u64>,
    /// 当前选中的自动化点：曲线 id + 点在排序后 `points` 里的下标。
    pub(in crate::ui::player_view) automation_selected: Option<(u64, usize)>,
    /// 子轨道上右键时的命中结果，给上下文菜单用（菜单项在绘制时就固定了，
    /// 只能靠这个字段把「点的是哪个点」带到分发那一刻）。
    pub(in crate::ui::player_view) automation_context: Option<(u64, usize)>,
    /// 当前选中的标记 id。删除 / 重命名以它为目标。
    pub(in crate::ui::player_view) selected_marker: Option<u64>,
    /// 标记带上右键的位置（工程帧），给「在此处加标记」用。
    pub(in crate::ui::player_view) marker_context_frame: Option<Frames>,
    /// 时间线的横向滚动位置。
    pub(in crate::ui::player_view) timeline_scroll: ScrollHandle,
    /// 时间线的纵向滚动位置。左右两列放在同一个滚动容器里，所以一个句柄就够。
    pub(in crate::ui::player_view) timeline_vscroll: ScrollHandle,
    /// 每轨的增益 / 声像滑块。轨道增删时同步，切进时间线时补齐。
    pub(in crate::ui::player_view) track_sliders: HashMap<u64, TrackSliders>,

    /// 混音器面板是否展开。
    pub(in crate::ui::player_view) mixer_open: bool,
    /// 混音器里每轨的推子 / 声像。和轨道头那一套分开建：两处同时可见，
    /// 共用同一个 `Entity` 会让滑块的悬停 / 拖动状态互相干扰。
    pub(in crate::ui::player_view) mixer_sliders: HashMap<u64, MixerSliders>,
    /// 主推子。主总线没有声像，只有这一条。
    pub(in crate::ui::player_view) mixer_master_gain: Option<Entity<SliderState>>,
    /// 正在拖的混音器控件。一次拖动只压一步撤销，松手才清。
    pub(in crate::ui::player_view) mixer_drag: Option<(u64, MixerParam)>,
    /// 正在拖的效果槽参数（槽 id, 参数编号, 是否开了自动化录制）。
    /// 第三项决定松手时的撤销快照从哪儿来：录制压过就不再重复压。
    pub(in crate::ui::player_view) slot_param_drag: Option<(u64, u32, bool)>,
    /// 混音器的横向滚动位置。
    pub(in crate::ui::player_view) mixer_scroll: ScrollHandle,
    /// 混音器每轨 / 主总线的电平表显示状态（峰值、保持、削波）。
    pub(in crate::ui::player_view) mixer_meter: MeterDisplay,
    /// 自动化这一块真正生效的值：曲线 id → 值。混音线程写、`tick` 读回来。
    ///
    /// 界面不去碰曲线求值：被写入接管的曲线这一块由手上的推子说话，
    /// 自己算会显示一个没在用的数。
    pub(in crate::ui::player_view) mixer_auto: HashMap<u64, f32>,
    /// 常驻 tick 的间隔。混音器展开时缩短到 30 Hz 左右，让电平表跟得上；
    /// 由 `tick` 自己写，异步循环每次醒来读一次。
    pub(in crate::ui::player_view) tick_span: Rc<Cell<Duration>>,
}

/// 一次频谱试听的现场。
///
/// 试听是把修复结果渲染成临时 WAV 再交给播放器放的：这样位置和时长都与原曲
/// 一致，也不用改引擎的解码链路。代价是播放队列会被这一首顶掉，所以要把原来
/// 那首和播放位置记下来，退出试听时接回去。
pub(in crate::ui::player_view) struct PreviewState {
    /// 临时 WAV，退出试听时删掉。
    pub path: PathBuf,
    pub original: Arc<TrackMeta>,
    pub position: f64,
}
