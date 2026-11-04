//! 片段变速 / 变调的界面入口。
//!
//! 两个输入框共用一套打开逻辑，只有范围、文案与落点不同。字段本身由
//! `Clip::set_rate` / `set_pitch` 维护，这里只管撤销、同步引擎和提示。

use std::cell::Cell;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{MAX_PITCH, MAX_RATE, MIN_PITCH, MIN_RATE};

use super::view::PlayerView;

/// 变速倍速的显示文本：0.5 / 0.75 / 1.25 / 2，去掉多余的零。
pub(super) fn rate_text(rate: f32) -> String {
    let text = format!("{rate:.2}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".into()
    } else {
        trimmed.into()
    }
}

/// 变调的显示文本：0 读作「原调」，其余带正负号。
pub(super) fn pitch_text(semitones: f32) -> String {
    if semitones.abs() < 1e-3 {
        "原调".into()
    } else {
        format!("{semitones:+} 半音")
    }
}

impl PlayerView {
    /// 设置片段倍速，并按住素材内容重算时间线长度。
    pub(crate) fn set_clip_rate(&mut self, clip_id: u64, rate: f32, cx: &mut Context<Self>) {
        if !rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&rate) {
            return;
        }
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        if (clip.rate - rate).abs() < 1e-4 {
            return;
        }

        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.set_rate(rate);
        }
        self.sync_project();
        self.edit_notice(format!("片段速度改为 {}×", rate_text(rate)), cx);
    }

    /// 设置片段变调（半音）。时长不变，只换音高。
    pub(crate) fn set_clip_pitch(&mut self, clip_id: u64, semitones: f32, cx: &mut Context<Self>) {
        if !semitones.is_finite() || !(MIN_PITCH..=MAX_PITCH).contains(&semitones) {
            return;
        }
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        if (clip.pitch_semitones - semitones).abs() < 1e-4 {
            return;
        }

        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.set_pitch(semitones);
        }
        self.sync_project();
        self.edit_notice(format!("片段变调改为 {}", pitch_text(semitones)), cx);
    }

    pub(crate) fn open_rate_dialog(
        &mut self,
        clip_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_time_fit_dialog(clip_id, TimeFitEdit::Rate, window, cx);
    }

    pub(crate) fn open_pitch_dialog(
        &mut self,
        clip_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_time_fit_dialog(clip_id, TimeFitEdit::Pitch, window, cx);
    }

    fn open_time_fit_dialog(
        &mut self,
        clip_id: u64,
        kind: TimeFitEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let current = kind.current(clip);
        let range = kind.range();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{current:.2}"))
                .placeholder(kind.placeholder())
        });
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title(kind.title())
                .description(kind.hint(range))
                .ok_text("应用")
                .cancel_text("取消")
                .child(Input::new(&input))
                .on_ok({
                    let input = input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let text = input.read(cx).value().trim().to_string();
                        let Ok(value) = text.parse::<f32>() else {
                            // 返回 false：不关对话框，让用户接着改。
                            return false;
                        };
                        let (min, max) = range;
                        if !value.is_finite() || value < min || value > max {
                            return false;
                        }
                        let Some(view) = view.upgrade() else {
                            return true;
                        };
                        view.update(cx, |this, cx| match kind {
                            TimeFitEdit::Rate => this.set_clip_rate(clip_id, value, cx),
                            TimeFitEdit::Pitch => this.set_clip_pitch(clip_id, value, cx),
                        });
                        true
                    }
                })
        });
    }
}

/// 两个数值输入：倍速与变调。
#[derive(Clone, Copy)]
enum TimeFitEdit {
    Rate,
    Pitch,
}

impl TimeFitEdit {
    fn title(self) -> &'static str {
        match self {
            Self::Rate => "片段变速",
            Self::Pitch => "片段变调",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Rate => "倍速，例如 0.75",
            Self::Pitch => "半音，例如 -3",
        }
    }

    fn range(self) -> (f32, f32) {
        match self {
            Self::Rate => (MIN_RATE, MAX_RATE),
            Self::Pitch => (MIN_PITCH, MAX_PITCH),
        }
    }

    fn current(self, clip: &ngy_daw::project::Clip) -> f32 {
        match self {
            Self::Rate => clip.rate,
            Self::Pitch => clip.pitch_semitones,
        }
    }

    fn hint(self, (min, max): (f32, f32)) -> String {
        match self {
            Self::Rate => {
                format!("把播放速度改成 {min}–{max} 倍，音高不变；片段占用的时间线长度会跟着变。")
            }
            Self::Pitch => {
                format!("把音高移动 {min}–{max} 半音，时长不变；正数升高、负数降低。")
            }
        }
    }
}
