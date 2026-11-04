//! 菜单栏：菜单项、状态文案与统一分发。
//!
//! 用 `dropdown_menu` 自绘，而不是 `AppMenuBar`：后者只从全局注册的 action 菜单
//! 里取内容，而这里的每一项都要拿到 `Context<PlayerView>`（弹对话框、切主题），
//! 直接回调比注册一堆 action 少一层间接。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::export::BitDepth;
use ngy_daw::engine::Normalize;
use ngy_daw::project::{AutomationMode, Curve};

use crate::shell;

use super::settings::write_setting;
use super::timeline::{FadeEdge, ViewMode};
use super::timeline_export::{
    depth_menu_label, depth_setting, dither_menu_label, dither_setting, next_depth, next_dither,
    next_normalize, normalize_menu_label, normalize_setting, stem_bus_menu_label, stem_bus_setting,
    stems_menu_label, stems_setting,
};
use super::view::PlayerView;

/// 菜单栏里能触发的事情。
///
/// 菜单项的回调只能是 `Fn`，闭包被放进弹层后就无法再按值取用；
/// 用一个 `Copy` 的枚举回到 `PlayerView::run_menu_action` 统一分发。
#[derive(Clone, Copy)]
pub(super) enum MenuAction {
    OpenFiles,
    OpenFolder,
    /// 新建一份空的工程（会丢掉当前工程里未保存的改动）。
    NewProject,
    OpenProject,
    SaveProject,
    /// 时间线：把整份工程或选区离线混成音频文件。
    RenderProject,
    /// 精确输入导出区间的起点与终点。
    SetExportRange,
    /// 在「关闭 → 峰值 → 响度」之间轮换导出归一化方式。
    CycleExportNormalize,
    /// 在 16 bit 与 24 bit 之间切换 WAV 导出的位深。
    CycleExportDepth,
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
    /// 时间线：撤销上一步编辑。
    Undo,
    /// 时间线：重做刚撤销的一步。
    Redo,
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
    Quit,
    /// 列表行的右键菜单：删掉第 N 首（N 是列表里的真实下标）。
    RemoveTrack(usize),
    /// 列表行的右键菜单：在文件管理器里定位第 N 首。
    RevealTrack(usize),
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
}

/// 可选的播放速度。不给连续推子：变速会连带变调，档位比「随便拖」好预期。
const SPEEDS: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

fn speed_label(speed: f32) -> String {
    if (speed - speed.round()).abs() < 0.001 {
        format!("{speed:.0}×")
    } else {
        format!("{speed:.2}×")
    }
}

/// 造一个菜单项。视图已经关掉时点击什么也不做。
pub(super) fn menu_item(
    view: &WeakEntity<PlayerView>,
    action: MenuAction,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    checked: bool,
) -> PopupMenuItem {
    let view = view.clone();
    let mut item = PopupMenuItem::new(label).checked(checked);
    if let Some(icon) = icon {
        item = item.icon(icon);
    }
    item.on_click(move |_, window, cx| {
        if let Some(view) = view.upgrade() {
            view.update(cx, |this, cx| this.run_menu_action(action, window, cx));
        }
    })
}

/// 把曲目送去另一个列表的两种方式：复制一份，或者挪走。
#[derive(Clone, Copy)]
pub(super) enum TrackTransfer {
    Add,
    Move,
}

impl TrackTransfer {
    fn label(self) -> &'static str {
        match self {
            TrackTransfer::Add => "添加到列表",
            TrackTransfer::Move => "移动到列表",
        }
    }

    fn icon(self) -> IconName {
        match self {
            TrackTransfer::Add => IconName::ListPlus,
            TrackTransfer::Move => IconName::ListEnd,
        }
    }

    fn action(self, from: usize, list: u64) -> MenuAction {
        match self {
            TrackTransfer::Add => MenuAction::AddTrackTo { from, list },
            TrackTransfer::Move => MenuAction::MoveTrackTo { from, list },
        }
    }
}

/// 「添加到列表 / 移动到列表」的子菜单：列出所有能接收第 `from` 首的列表。
///
/// 没有去处时摆一个灰项，而不是让整项消失——用户至少能看出功能在哪、为什么不能用。
pub(super) fn playlist_submenu(
    menu: PopupMenu,
    view: &WeakEntity<PlayerView>,
    lists: &[(u64, String)],
    transfer: TrackTransfer,
    from: usize,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let label = transfer.label();
    if lists.is_empty() {
        return menu.item(
            PopupMenuItem::new(label)
                .icon(transfer.icon())
                .disabled(true),
        );
    }

    let view = view.clone();
    let lists = lists.to_vec();
    menu.submenu_with_icon(
        Some(transfer.icon().into()),
        label,
        window,
        cx,
        move |menu, _, _| {
            lists.iter().fold(menu, |menu, (id, name)| {
                let action = transfer.action(from, *id);
                menu.item(menu_item(&view, action, name.clone(), None, false))
            })
        },
    )
}

impl PlayerView {
    /// 菜单项统一入口：每一项最终都落到已有的按钮处理函数上。
    pub(super) fn run_menu_action(
        &mut self,
        action: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            MenuAction::OpenFiles => self.open_files(window, cx),
            MenuAction::OpenFolder => self.open_folder(window, cx),
            MenuAction::NewProject => self.new_project(cx),
            MenuAction::OpenProject => self.open_project_dialog(window, cx),
            MenuAction::SaveProject => self.save_project_dialog(window, cx),
            MenuAction::RenderProject => self.render_project_dialog(window, cx),
            MenuAction::SetExportRange => self.open_export_range_dialog(window, cx),
            MenuAction::CycleExportNormalize => {
                self.export_normalize = next_normalize(self.export_normalize);
                write_setting(
                    "daw.export.normalize",
                    normalize_setting(self.export_normalize),
                );
                cx.notify();
            }
            MenuAction::CycleExportDepth => {
                self.export_depth = next_depth(self.export_depth);
                write_setting("daw.export.depth", depth_setting(self.export_depth));
                cx.notify();
            }
            MenuAction::CycleExportDither => {
                self.export_dither = next_dither(self.export_dither);
                write_setting("daw.export.dither", dither_setting(self.export_dither));
                cx.notify();
            }
            MenuAction::ToggleExportStems => {
                self.export_stems = !self.export_stems;
                write_setting("daw.export.stems", stems_setting(self.export_stems));
                cx.notify();
            }
            MenuAction::ToggleStemBus => {
                self.stem_include_bus = !self.stem_include_bus;
                write_setting(
                    "daw.export.stem-bus",
                    stem_bus_setting(self.stem_include_bus),
                );
                cx.notify();
            }
            MenuAction::RevealLastExport => self.reveal_last_export(cx),
            MenuAction::ToggleTimeline => {
                let next = if self.mode == ViewMode::Timeline {
                    ViewMode::Player
                } else {
                    ViewMode::Timeline
                };
                self.set_view_mode(next, window, cx);
            }
            MenuAction::SplitClip(clip) => self.split_clip_at_playhead(clip, cx),
            MenuAction::TrimClipToSelection(clip) => self.trim_clip_to_selection(clip, cx),
            MenuAction::DeleteClipSelection(clip) => self.delete_clip_selection(clip, cx),
            MenuAction::InsertSilenceInClip(clip) => self.insert_silence_in_clip(clip, window, cx),
            MenuAction::SetClipRate(clip) => self.open_rate_dialog(clip, window, cx),
            MenuAction::SetClipPitch(clip) => self.open_pitch_dialog(clip, window, cx),
            MenuAction::ReverseClipSelection(clip) => self.reverse_clip_selection(clip, cx),
            MenuAction::GainClip(clip) => self.gain_clip_db(clip, window, cx),
            MenuAction::NormalizeClip(clip) => self.normalize_clip_peak(clip, window, cx),
            MenuAction::ClearClipEdits(clip) => self.clear_clip_edits(clip, cx),
            MenuAction::RemoveClip(clip) => self.remove_timeline_clip(clip, cx),
            MenuAction::ClearClipFades(clip) => self.clear_clip_fades(clip, cx),
            MenuAction::SetFadeIn(clip) => self.open_fade_dialog(clip, FadeEdge::In, window, cx),
            MenuAction::SetFadeOut(clip) => self.open_fade_dialog(clip, FadeEdge::Out, window, cx),
            MenuAction::CycleFadeCurve(clip) => self.cycle_fade_curve(clip, cx),
            MenuAction::SetClipEnvelope(clip) => self.open_envelope_dialog(clip, window, cx),
            MenuAction::ClearClipEnvelope(clip) => self.clear_clip_envelope(clip, cx),
            MenuAction::AddTrackFromFile => self.add_track_dialog(window, cx),
            MenuAction::AddTrackFromPlaylist(index) => {
                // 先克隆出来：`add_track_from_meta` 要改工程，不能同时借着列表。
                let meta = self.active_tracks().get(index).cloned();
                if let Some(meta) = meta {
                    self.add_track_from_meta(&meta, window, cx);
                }
            }
            MenuAction::ResetTrackGain(track) => self.reset_track_gain(track, window, cx),
            MenuAction::RemoveTimelineTrack(track) => self.remove_timeline_track(track, cx),
            MenuAction::ToggleSnap => {
                self.timeline_snap = !self.timeline_snap;
                write_setting("daw.snap", if self.timeline_snap { "1" } else { "0" });
                self.daw_notice = Some((
                    if self.timeline_snap {
                        "吸附：开".into()
                    } else {
                        "吸附：关".into()
                    },
                    std::time::Instant::now(),
                ));
                cx.notify();
            }
            MenuAction::SetAutomationMode(track, mode) => self.set_automation_mode(track, mode, cx),
            MenuAction::ToggleAutomationLane(track) => self.toggle_automation_lane(track, cx),
            MenuAction::RemoveSelectedAutomationPoint => self.remove_selected_automation_point(cx),
            MenuAction::SetSelectedAutomationCurve(curve) => {
                self.set_selected_automation_curve(curve, cx)
            }
            MenuAction::AddMarkerAtPlayhead => {
                self.add_marker_at_playhead(cx);
            }
            MenuAction::AddMarkerHere => {
                self.add_marker_here(cx);
            }
            MenuAction::RenameMarker(id) => self.open_marker_name_dialog(id, window, cx),
            MenuAction::RemoveMarker(id) => {
                self.remove_marker(id, cx);
            }
            MenuAction::RemoveSelectedMarker => {
                self.remove_selected_marker(cx);
            }
            MenuAction::SelectMarkerSegment => {
                self.select_marker_segment(cx);
            }
            MenuAction::Undo => self.undo(window, cx),
            MenuAction::Redo => self.redo(window, cx),
            MenuAction::LoadLyrics => self.pick_lyrics(window, cx),
            MenuAction::ConvertFormats => self.open_convert_dialog(window, cx),
            MenuAction::DefaultPlayer => self.open_default_dialog(window, cx),
            MenuAction::OpenDefaultApps => self.reopen_settings(cx),
            MenuAction::Unregister => self.confirm_unregister(window, cx),
            MenuAction::ToggleAutoMaintain => self.toggle_auto_maintain(cx),
            MenuAction::ToggleTheme => self.toggle_theme(window, cx),
            MenuAction::ToggleReplayGain => self.toggle_replay_gain(cx),
            MenuAction::AudioEffects => self.open_effects_dialog(window, cx),
            MenuAction::SetSpeed(speed) => self.set_speed(speed, cx),
            MenuAction::WaveformEditor => self.open_editor_dialog(window, cx),
            MenuAction::SpectralRepair => self.open_spectral(window, cx),
            MenuAction::RemoveTrack(index) => self.remove_track(index, cx),
            MenuAction::RevealTrack(index) => self.reveal_track(index, cx),
            MenuAction::AddTrackTo { from, list } => self.add_track_to_playlist(from, list, cx),
            MenuAction::MoveTrackTo { from, list } => self.move_track_to_playlist(from, list, cx),
            MenuAction::Quit => window.remove_window(),
        }
    }

    /// 「设为默认播放器」菜单项的状态：文案、图标、勾选都要说出当前进度，
    /// 否则用户点完不知道有没有生效。
    fn default_player_entry(&self) -> (String, IconName, bool) {
        match self.shell_status {
            // 带省略号：点它是弹确认层，不是立刻动手。
            shell::Status::Unsupported | shell::Status::Absent => {
                ("设为默认音频播放器…".to_string(), IconName::Settings, false)
            }
            shell::Status::Registered { defaults, total } if total > 0 && defaults == total => {
                ("已是默认音频播放器".to_string(), IconName::Settings, true)
            }
            shell::Status::Registered { defaults, total } if defaults > 0 => (
                format!("已默认 {defaults}/{total} 种格式"),
                IconName::Settings,
                false,
            ),
            shell::Status::Registered { .. } => {
                ("已登记为打开方式".to_string(), IconName::Settings, false)
            }
        }
    }

    /// 变速。引擎会重建重采样器并从当前位置重新对齐，界面只记住当前值。
    pub(super) fn set_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        self.speed = speed.clamp(0.25, 4.0);
        if let Some(player) = &self.player {
            player.set_speed(self.speed);
        }
        write_setting("speed", &format!("{:.2}", self.speed));
        cx.notify();
    }

    /// 重放增益开关。改变的是音频回调读的原子量，正在播的曲子立刻生效。
    pub(super) fn toggle_replay_gain(&mut self, cx: &mut Context<Self>) {
        self.replay_gain = !self.replay_gain;
        if let Some(player) = &self.player {
            player.set_replay_gain(self.replay_gain);
        }
        write_setting("replay-gain", if self.replay_gain { "1" } else { "0" });
        cx.notify();
    }

    pub(super) fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dark = !self.dark;
        Theme::change(
            if self.dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            Some(window),
            cx,
        );
        cx.notify();
    }

    /// 顶部菜单栏。
    pub(super) fn render_menu_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let top = |id: &'static str, label: &'static str| {
            Button::new(id).ghost().small().compact().label(label)
        };

        let (shell_label, shell_icon, shell_checked) = self.default_player_entry();
        // 非 Windows 没有「默认播放器」这回事，整个「设置」菜单都不出现。
        let supports_shell = !matches!(self.shell_status, shell::Status::Unsupported);
        let total = shell::extensions().len();
        // 状态行：登记是「能不能出现」，默认是「真的抢到没有」，两者分开说。
        let status_text = match self.shell_status {
            shell::Status::Unsupported => String::new(),
            shell::Status::Absent => format!("已登记关联：0/{total} 个格式"),
            shell::Status::Registered { defaults, .. } if defaults > 0 => {
                format!("已登记关联：{total}/{total} 个格式 · 已默认 {defaults}")
            }
            shell::Status::Registered { .. } => format!("已登记关联：{total}/{total} 个格式"),
        };
        let auto_maintain = self.auto_maintain;

        let file_view = view.clone();
        // 菜单项只能拿 `Copy` 的值，勾选状态在建菜单时就得读出来。
        let export_normalize = self.export_normalize;
        let export_depth = self.export_depth;
        let export_stems = self.export_stems;
        let export_stem_bus = self.stem_include_bus;
        let export_dither = self.export_dither;
        let file_menu = top("menu-file-button", "文件").dropdown_menu(move |menu, _, _| {
            menu.item(menu_item(
                &file_view,
                MenuAction::NewProject,
                "新建工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::OpenProject,
                "打开工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SaveProject,
                "保存工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::RenderProject,
                "导出工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SetExportRange,
                "设置导出区间…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleExportNormalize,
                normalize_menu_label(export_normalize),
                None,
                export_normalize != Normalize::Off,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleExportDepth,
                depth_menu_label(export_depth),
                None,
                export_depth == BitDepth::Bits24,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleExportDither,
                dither_menu_label(export_dither),
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::ToggleExportStems,
                stems_menu_label(export_stems),
                None,
                export_stems,
            ))
            // 分轨关着时口径没意义，灰掉但仍显示：用户得看得出这一项在哪。
            .item(
                menu_item(
                    &file_view,
                    MenuAction::ToggleStemBus,
                    stem_bus_menu_label(export_stem_bus),
                    None,
                    export_stem_bus,
                )
                .disabled(!export_stems),
            )
            .item(menu_item(
                &file_view,
                MenuAction::RevealLastExport,
                "定位上次导出的文件",
                Some(IconName::FolderOpen),
                false,
            ))
            .separator()
            .item(menu_item(
                &file_view,
                MenuAction::OpenFiles,
                "打开文件…",
                Some(IconName::FilePlus),
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::OpenFolder,
                "打开文件夹…",
                Some(IconName::FolderOpen),
                false,
            ))
            .separator()
            .item(menu_item(
                &file_view,
                MenuAction::LoadLyrics,
                "加载歌词…",
                Some(IconName::FileText),
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::ConvertFormats,
                "格式转换…",
                Some(IconName::ArrowRightLeft),
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::WaveformEditor,
                "波形与导出…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SpectralRepair,
                "频谱修复…",
                None,
                false,
            ))
            .separator()
            .item(menu_item(&file_view, MenuAction::Quit, "退出", None, false))
        });

        let edit_view = view.clone();
        let can_undo = self.can_undo();
        let can_redo = self.can_redo();
        let snap_on = self.timeline_snap;
        let edit_menu = top("menu-edit-button", "编辑").dropdown_menu(move |menu, _, _| {
            menu.item(
                menu_item(&edit_view, MenuAction::Undo, "撤销", None, false).disabled(!can_undo),
            )
            .item(menu_item(&edit_view, MenuAction::Redo, "重做", None, false).disabled(!can_redo))
            .separator()
            .item(menu_item(
                &edit_view,
                MenuAction::ToggleSnap,
                if snap_on {
                    "吸附：开（按住 Shift 临时关闭）"
                } else {
                    "吸附：关"
                },
                None,
                snap_on,
            ))
        });

        let play_view = view.clone();
        let replay_gain = self.replay_gain;
        let speed = self.speed;
        let play_menu = top("menu-play-button", "播放").dropdown_menu(move |menu, window, cx| {
            let menu = menu
                .item(menu_item(
                    &play_view,
                    MenuAction::ToggleReplayGain,
                    "重放增益（ReplayGain）",
                    None,
                    replay_gain,
                ))
                .separator()
                .item(menu_item(
                    &play_view,
                    MenuAction::AudioEffects,
                    "音频效果…",
                    None,
                    false,
                ));
            let speed_view = play_view.clone();
            menu.submenu_with_icon(None, "播放速度", window, cx, move |menu, _, _| {
                SPEEDS.iter().fold(menu, |menu, value| {
                    menu.item(menu_item(
                        &speed_view,
                        MenuAction::SetSpeed(*value),
                        speed_label(*value),
                        None,
                        (speed - value).abs() < 0.001,
                    ))
                })
            })
        });

        let theme_view = view.clone();
        let dark = self.dark;
        let timeline = self.mode == ViewMode::Timeline;
        let view_menu = top("menu-view-button", "视图").dropdown_menu(move |menu, _, _| {
            menu.item(menu_item(
                &theme_view,
                MenuAction::ToggleTimeline,
                "多轨时间线",
                None,
                timeline,
            ))
            .separator()
            .item(menu_item(
                &theme_view,
                MenuAction::ToggleTheme,
                "深色模式",
                None,
                dark,
            ))
        });

        let settings_view = view;
        let settings_menu = top("menu-settings-button", "设置").dropdown_menu(move |menu, _, _| {
            menu.item(menu_item(
                &settings_view,
                MenuAction::DefaultPlayer,
                shell_label.clone(),
                Some(shell_icon),
                shell_checked,
            ))
            .item(menu_item(
                &settings_view,
                MenuAction::OpenDefaultApps,
                "打开系统默认应用设置",
                None,
                false,
            ))
            .separator()
            .item(menu_item(
                &settings_view,
                MenuAction::Unregister,
                "移除本程序的文件关联",
                None,
                false,
            ))
            .separator()
            .item(menu_item(
                &settings_view,
                MenuAction::ToggleAutoMaintain,
                "启动时自动维护关联",
                None,
                auto_maintain,
            ))
            .separator()
            .item(PopupMenuItem::new(status_text.clone()).disabled(true))
        });

        // `Button` 是 RenderOnce，挂不上 test_support；包一层给它一个可点中的身份。
        let slot = |id: &'static str, menu: AnyElement| div().id(id).test_support().child(menu);

        h_flex()
            .gap_1()
            .items_center()
            .child(slot("menu-file", file_menu.into_any_element()))
            .child(slot("menu-edit", edit_menu.into_any_element()))
            .child(slot("menu-play", play_menu.into_any_element()))
            .child(slot("menu-view", view_menu.into_any_element()))
            .when(supports_shell, |this| {
                this.child(slot("menu-settings", settings_menu.into_any_element()))
            })
    }
}
