//! 查表命中之后的分发：动作体从原来的 `match key` 整体平移到这里。
//!
//! 键位怎么按属于配置，按下去做什么属于业务；两者拆开之后改键不用碰这里。

use gpui_kit::*;

use super::super::ab_loop::AbPoint;
use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::table::KeyAction;

impl PlayerView {
    pub(in crate::ui::player_view) fn run_key_action(
        &mut self,
        action: KeyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            // 撤销栈有两套：时间线改工程，频谱面板改修复涂鸦；播放列表不参与。
            KeyAction::Undo => match self.mode {
                ViewMode::Timeline => self.undo(window, cx),
                ViewMode::Spectral => self.spectral_undo(false, cx),
                ViewMode::Player => {}
            },
            KeyAction::Redo => match self.mode {
                ViewMode::Timeline => self.redo(window, cx),
                ViewMode::Spectral => self.spectral_undo(true, cx),
                ViewMode::Player => {}
            },
            // 两套视图各有自己的传输控制，空格跟着当前视图走。
            KeyAction::TogglePlay => {
                if self.mode == ViewMode::Timeline {
                    self.daw_toggle(cx);
                } else {
                    self.toggle(window, cx);
                }
            }
            KeyAction::ToggleSelectionLoop => {
                if self.mode == ViewMode::Timeline {
                    self.toggle_selection_loop(cx);
                }
            }
            KeyAction::AddMarker => {
                if self.mode == ViewMode::Timeline {
                    self.add_marker_at_playhead(cx);
                }
            }
            KeyAction::AddNamedMarker => {
                if self.mode == ViewMode::Timeline {
                    let id = self.add_marker_at_playhead(cx);
                    self.open_marker_name_dialog(id, window, cx);
                }
            }
            KeyAction::NudgeRangeBack => {
                if self.mode == ViewMode::Timeline {
                    self.nudge_export_range(false, -1, cx);
                }
            }
            KeyAction::NudgeRangeBackFine => {
                if self.mode == ViewMode::Timeline {
                    self.nudge_export_range(true, -1, cx);
                }
            }
            KeyAction::NudgeRangeForward => {
                if self.mode == ViewMode::Timeline {
                    self.nudge_export_range(false, 1, cx);
                }
            }
            KeyAction::NudgeRangeForwardFine => {
                if self.mode == ViewMode::Timeline {
                    self.nudge_export_range(true, 1, cx);
                }
            }
            KeyAction::SeekBack => self.seek_by(-5.0, cx),
            KeyAction::SeekForward => self.seek_by(5.0, cx),
            // Ctrl+方向键细调 1 秒，和整段跳转共用 `seek_by`（时间线模式下自动转给 DAW）。
            KeyAction::SeekBackOneSecond => self.seek_by(-1.0, cx),
            KeyAction::SeekForwardOneSecond => self.seek_by(1.0, cx),
            KeyAction::VolumeUp => self.nudge_keyboard_volume(0.05, window, cx),
            KeyAction::VolumeDown => self.nudge_keyboard_volume(-0.05, window, cx),
            KeyAction::NextTrack => self.step(1, window, cx),
            KeyAction::PreviousTrack => self.step(-1, window, cx),
            KeyAction::RemoveCurrent => self.remove_current(cx),
            // A/B 点属于播放列表的播放位置；时间线模式在 `set_ab_point` 里给出提示。
            KeyAction::SetLoopA => self.set_ab_point(AbPoint::A, cx),
            KeyAction::SetLoopB => self.set_ab_point(AbPoint::B, cx),
        }
    }

    fn nudge_keyboard_volume(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = &self.player else {
            return;
        };
        let volume = (player.snapshot().volume + delta).clamp(0.0, 1.0);
        player.set_volume(volume);
        self.volume
            .update(cx, |state, cx| state.set_value(volume, window, cx));
    }
}
