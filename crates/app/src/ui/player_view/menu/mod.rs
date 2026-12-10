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

use ngy_audio_engine::export::{BitDepth, ExportFormat};
use ngy_audio_engine::output::OutputMode;
use ngy_daw::engine::{CustomPreset, Normalize, RenderPreset};

use crate::shell;

use super::ab_loop::AbPoint;
use super::settings::write_setting;
use super::timeline::{FadeEdge, ViewMode};
use super::timeline_export::{
    bitrate_menu_label, bitrate_setting, depth_menu_label, depth_setting, dither_menu_label,
    dither_setting, next_bitrate, next_depth, next_dither, next_normalize, next_preset,
    normalize_menu_label, normalize_setting, preset_menu_label, preset_setting,
    segment_head_menu_label, segment_head_setting, stem_bus_menu_label, stem_bus_setting,
    stems_menu_label, stems_setting,
};
use super::view::PlayerView;

mod action;
mod bar;

pub(super) use action::MenuAction;

/// 可选的播放速度。不给连续推子：变速会连带变调，档位比「随便拖」好预期。
const SPEEDS: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

fn speed_label(speed: f32) -> String {
    if (speed - speed.round()).abs() < 0.001 {
        format!("{speed:.0}×")
    } else {
        format!("{speed:.2}×")
    }
}

/// 菜单里的一行状态：这台机器现在能把工程导成哪些格式。
///
/// 缺 ffmpeg 或编码器时，保存框里选到不可用的格式只会得到一次失败的渲染；
/// 提前写清楚，用户就不用点进去才知道。
fn available_export_formats() -> String {
    let available: Vec<&str> = ExportFormat::ALL
        .iter()
        .filter(|format| format.available())
        .map(|format| format.label())
        .collect();
    if available.len() == 1 {
        format!(
            "可用导出格式：{}（其余格式需要 ffmpeg 及其编码器）",
            available[0]
        )
    } else {
        format!("可用导出格式：{}", available.join(" / "))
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

/// 把曲目送去另一张歌单的两种方式：复制一份，或者挪走。
#[derive(Clone, Copy)]
pub(super) enum TrackTransfer {
    Add,
    Move,
}

impl TrackTransfer {
    fn label(self) -> &'static str {
        match self {
            TrackTransfer::Add => "添加到歌单",
            TrackTransfer::Move => "移动到歌单",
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

/// 「添加到歌单 / 移动到歌单」的子菜单：列出所有能接收第 `from` 首的歌单。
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
            MenuAction::RelinkSources => self.relink_sources_dialog(window, cx),
            MenuAction::CollectSources => self.collect_sources(window, cx),
            MenuAction::AssetPool => self.open_asset_pool(window, cx),
            MenuAction::SaveSnapshot => self.save_snapshot(cx),
            MenuAction::RestoreSnapshot => self.restore_snapshot_dialog(window, cx),
            MenuAction::SaveAsTemplate => self.save_as_template(cx),
            MenuAction::NewFromTemplate => self.new_from_template_dialog(window, cx),
            MenuAction::Diagnostics => self.show_diagnostics(window, cx),
            MenuAction::RenderProject => self.render_project_dialog(window, cx),
            MenuAction::RenderSegments => self.render_segments_dialog(window, cx),
            MenuAction::ToggleSegmentHead => {
                self.export_segment_head = !self.export_segment_head;
                write_setting(
                    "daw.export.segment-head",
                    segment_head_setting(self.export_segment_head),
                );
                cx.notify();
            }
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
            MenuAction::CycleExportBitrate => {
                self.export_bitrate = next_bitrate(self.export_bitrate);
                write_setting("daw.export.bitrate", bitrate_setting(self.export_bitrate));
                cx.notify();
            }
            MenuAction::CycleRenderPreset => {
                self.render_preset = next_preset(self.render_preset);
                write_setting("daw.export.preset", &preset_setting(self.render_preset));
                cx.notify();
            }
            MenuAction::SaveCustomPreset => {
                let custom = CustomPreset {
                    normalize: self.export_normalize,
                    depth: self.export_depth,
                    dither: self.export_dither,
                    bitrate_kbps: self.export_bitrate,
                    output_rate: None,
                    true_peak_ceiling_db: None,
                };
                self.render_preset = RenderPreset::Custom(custom);
                write_setting("daw.export.preset", &preset_setting(self.render_preset));
                self.export_notice("已把当前导出设置存为自定义预设".into());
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
            MenuAction::SetActiveTake(clip) => self.activate_take(clip, cx),
            MenuAction::AssignCompTake(take) => self.assign_comp_take(take, cx),
            MenuAction::ClearComp(group) => self.clear_comp(group, cx),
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
            MenuAction::SetLoopA => self.set_ab_point(AbPoint::A, cx),
            MenuAction::SetLoopB => self.set_ab_point(AbPoint::B, cx),
            MenuAction::ClearAbLoop => self.clear_ab_loop(cx),
            MenuAction::Undo => self.undo(window, cx),
            MenuAction::Redo => self.redo(window, cx),
            MenuAction::OpenKeymap => self.open_keymap_dialog(window, cx),
            MenuAction::ResetKeymap => self.reset_keymap(cx),
            MenuAction::ImportKeymap => self.import_keymap_json(cx),
            MenuAction::ExportKeymap => self.export_keymap_json(cx),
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
            MenuAction::ScanPlugins => self.scan_plugins(cx),
            MenuAction::ToggleExclusiveOutput => {
                let next = match self.output_mode {
                    OutputMode::Shared => OutputMode::Exclusive,
                    OutputMode::Exclusive => OutputMode::Shared,
                };
                self.output_mode = next;
                write_setting("output.exclusive", next.to_setting());
                self.apply_output_mode(next, cx);
            }
            MenuAction::RemoveTrack(index) => self.remove_track(index, cx),
            MenuAction::RevealTrack(index) => self.reveal_track(index, cx),
            MenuAction::CopyTrackPath(index) => self.copy_track_path(index, cx),
            MenuAction::DeleteTrackFile(index) => self.confirm_delete_track_file(index, window, cx),
            MenuAction::AddTrackTo { from, list } => self.add_track_to_playlist(from, list, cx),
            MenuAction::MoveTrackTo { from, list } => self.move_track_to_playlist(from, list, cx),
            MenuAction::ViewPlaylist(index) => self.view_playlist_at(index, cx),
            MenuAction::PlayPlaylist(index) => self.play_playlist_at(index, window, cx),
            MenuAction::PlayPlaylistNext(index) => self.queue_playlist_next(index, window, cx),
            MenuAction::RenamePlaylist(index) => self.rename_playlist_at(index, window, cx),
            MenuAction::DeletePlaylist(index) => self.confirm_remove_playlist(index, window, cx),
            MenuAction::StartBatch => self.start_batch(cx),
            MenuAction::AddAllToQueue => self.add_all_to_queue(window, cx),
            MenuAction::RemoveFromQueue(position) => self.remove_from_queue(position, cx),
            MenuAction::CollectQueueTo(list) => self.collect_queue_to(list, cx),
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
}
