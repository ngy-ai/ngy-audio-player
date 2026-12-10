//! 菜单动作：`Copy` 的小枚举，所有菜单项的回调都送回 `run_menu_action`。

use ngy_daw::project::{AutomationMode, Curve};

/// 菜单栏里能触发的事情。
///
/// 菜单项的回调只能是 `Fn`，闭包被放进弹层后就无法再按值取用；
/// 用一个 `Copy` 的枚举回到 `PlayerView::run_menu_action` 统一分发。
#[derive(Clone, Copy)]
pub(in crate::ui::player_view) enum MenuAction {
    OpenFiles,
    OpenFolder,
    /// 新建一份空的工程（会丢掉当前工程里未保存的改动）。
    NewProject,
    OpenProject,
    SaveProject,
    /// 时间线：把整份工程或选区离线混成音频文件。
    RenderProject,
    /// 按标记把工程切成多个文件分别导出。
    RenderSegments,
    /// 分段导出是否包含第一个标记之前的头部。
    ToggleSegmentHead,
    /// 精确输入导出区间的起点与终点。
    SetExportRange,
    /// 在「关闭 → 峰值 → 响度」之间轮换导出归一化方式。
    CycleExportNormalize,
    /// 在 16 bit 与 24 bit 之间切换 WAV 导出的位深。
    CycleExportDepth,
    /// 在 128 / 192 / 256 kbps 之间轮换按码率编码格式的码率。
    CycleExportBitrate,
    /// 轮换「手动 / 流媒体 / 播客 / CD」导出预设。
    CycleRenderPreset,
    /// 把当前的位深、抖动、归一化、码率存成自定义预设。
    SaveCustomPreset,
    /// 在「自动 / 始终开 / 关闭」之间切换量化抖动。
    CycleExportDither,
    /// 导出成「每轨一个文件」，而不是混成一份。
    ToggleExportStems,
    /// 分轨要不要连带下游总线与主链。
    ToggleStemBus,
    /// 在文件管理器里定位上次导出的成品。
    RevealLastExport,
    /// 在「播放列表」和「多轨时间线」之间切换。
    ToggleTimeline,
    /// 素材被移走后，按文件名把它们指回新位置。
    RelinkSources,
    /// 把工程引用的素材复制进 `<工程名>.assets/`，让工程目录自包含。
    CollectSources,
    /// 看看工程引用了哪些素材、各被几处用着，顺带清理没人引用的副本。
    AssetPool,
    /// 给当前工程留一份带时间戳的只读快照。
    SaveSnapshot,
    /// 从快照恢复工程。
    RestoreSnapshot,
    /// 把当前工程的轨道结构存成模板（不含片段）。
    SaveAsTemplate,
    /// 从模板新建一个还没保存的工程。
    NewFromTemplate,
    /// 把设备 / 工程 / 依赖的状态摊成一段文本，可一键复制。
    Diagnostics,
    /// 时间线：在播放头处把片段切成两段。
    SplitClip(u64),
    /// 时间线：片段的样本级编辑（选区来自标尺的导出 / 循环区间）。
    TrimClipToSelection(u64),
    DeleteClipSelection(u64),
    InsertSilenceInClip(u64),
    /// 时间线：片段变速（倍速）。
    SetClipRate(u64),
    /// 时间线：片段变调（半音）。
    SetClipPitch(u64),
    /// 时间线：把标尺选区对应的素材倒过来放。
    ReverseClipSelection(u64),
    /// 时间线：给整段样本乘一个增益（dB）。
    GainClip(u64),
    /// 时间线：把片段峰值提到目标电平（dB）。
    NormalizeClip(u64),
    ClearClipEdits(u64),
    /// 时间线：删掉一个片段。
    RemoveClip(u64),
    /// 时间线：切到同组里的另一条 take。
    SetActiveTake(u64),
    /// 时间线：把标尺选区指定给这条 take（分段选遍）。
    AssignCompTake(u64),
    /// 时间线：清掉这个 take 组的拼版。
    ClearComp(u64),
    /// 时间线：把片段的淡入淡出清零。
    ClearClipFades(u64),
    /// 时间线：精确输入淡入长度（秒）。
    SetFadeIn(u64),
    /// 时间线：精确输入淡出长度（秒）。
    SetFadeOut(u64),
    /// 时间线：在三种淡化曲线之间轮换。
    CycleFadeCurve(u64),
    /// 时间线：在播放头处设一个增益包络点。
    SetClipEnvelope(u64),
    /// 时间线：清除片段的整条包络。
    ClearClipEnvelope(u64),
    /// 时间线：选文件加一条新轨道。
    AddTrackFromFile,
    /// 时间线：把当前播放列表里第 N 首加到新轨道。
    AddTrackFromPlaylist(usize),
    /// 时间线：轨道增益归零。
    ResetTrackGain(u64),
    /// 时间线：删掉整条轨道。
    RemoveTimelineTrack(u64),
    /// 时间线：开关拖动时的吸附。
    ToggleSnap,
    /// 时间线：切换某轨增益的自动化模式（关 / 读 / 触摸 / 写）。
    SetAutomationMode(u64, AutomationMode),
    /// 时间线：展开 / 折叠该轨的自动化子轨道。
    ToggleAutomationLane(u64),
    /// 时间线：删掉右键命中的那个自动化点。
    RemoveSelectedAutomationPoint,
    /// 时间线：改右键命中的那个点的段间过渡方式。
    SetSelectedAutomationCurve(Curve),
    /// 时间线：在播放头 / 右键处打一个标记。
    AddMarkerAtPlayhead,
    AddMarkerHere,
    /// 时间线：重命名 / 删除标记。
    RenameMarker(u64),
    RemoveMarker(u64),
    RemoveSelectedMarker,
    /// 时间线：把播放头所在的标记区间设成导出区间。
    SelectMarkerSegment,
    /// 播放列表：把当前播放位置设为 A / B 点（两点齐了开始循环）。
    SetLoopA,
    SetLoopB,
    /// 关掉 A/B 重复。
    ClearAbLoop,
    /// 时间线：撤销上一步编辑。
    Undo,
    /// 时间线：重做刚撤销的一步。
    Redo,
    /// 打开快捷键映射对话框。
    OpenKeymap,
    /// 把所有键位恢复成默认表。
    ResetKeymap,
    /// 从 JSON 导入键位表。
    ImportKeymap,
    /// 把当前键位表导出成 JSON。
    ExportKeymap,
    /// 给当前曲目挑一份 `.lrc`。
    LoadLyrics,
    /// 打开格式转换对话框。
    ConvertFormats,
    DefaultPlayer,
    OpenDefaultApps,
    Unregister,
    ToggleAutoMaintain,
    ToggleTheme,
    ToggleReplayGain,
    /// 打开音频效果面板（EQ / 压缩 / 噪声门）。
    AudioEffects,
    /// 变速播放（音调会跟着变）。
    SetSpeed(f32),
    /// 打开波形与导出面板。
    WaveformEditor,
    /// 打开频谱修复视图。
    SpectralRepair,
    /// 重新扫描系统里的 CLAP 插件并刷新目录缓存。
    ScanPlugins,
    /// 在共享 / 独占输出之间切换。独占失败会自动回退共享并提示原因。
    ToggleExclusiveOutput,
    Quit,
    /// 列表行的右键菜单：删掉第 N 首（N 是列表里的真实下标）。
    RemoveTrack(usize),
    /// 列表行的右键菜单：在文件管理器里定位第 N 首。
    RevealTrack(usize),
    /// 列表行的右键菜单：把第 N 首的文件路径复制到剪贴板。
    CopyTrackPath(usize),
    /// 列表行的右键菜单：连着磁盘上的文件一起删掉第 N 首。
    DeleteTrackFile(usize),
    /// 列表行的右键菜单：把第 N 首再放一份到 `list` 里。
    ///
    /// 目标用列表 id 而不是下标：菜单弹出来到点下去之间，用户可能删了别的列表。
    AddTrackTo {
        from: usize,
        list: u64,
    },
    /// 列表行的右键菜单：把第 N 首挪到 `list`，并从当前列表删掉。
    MoveTrackTo {
        from: usize,
        list: u64,
    },
    /// 歌单栏右键：切换到第 N 张歌单看一眼，不动播放。
    ViewPlaylist(usize),
    /// 歌单栏右键：用第 N 张歌单换掉播放列表，从第一首开始播。
    PlayPlaylist(usize),
    /// 歌单栏右键：把第 N 张歌单的曲目插到当前曲目后面。
    PlayPlaylistNext(usize),
    /// 歌单栏右键：重命名第 N 张歌单。
    RenamePlaylist(usize),
    /// 歌单栏右键：删除第 N 张歌单。
    DeletePlaylist(usize),
    /// 歌单页三点菜单：进入多选，之后可以批量移除 / 加入播放列表。
    StartBatch,
    /// 歌单页三点菜单：把这张歌单的全部曲目追加到播放列表。
    AddAllToQueue,
    /// 播放列表抽屉：把第 N 首从队列里摘掉。
    RemoveFromQueue(usize),
    /// 播放列表抽屉「收藏全部」：把整条队列收进这张歌单。
    CollectQueueTo(u64),
}
