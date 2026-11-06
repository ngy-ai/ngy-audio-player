//! 混音器标题栏上的监听增益。
//!
//! 软件监听只有一路输入（见 `ngy_daw::engine` 的 `monitor`），所以增益也只有一个：
//! 它存在「当前在监听的那条轨」上，跟着工程走，但界面上只露一处给全局调。
//! 上限写死在 0 dB —— 监听串回麦克风就会啸叫，界面不该假装可以给更多余量。

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{MAX_MONITOR_DB, MIN_GAIN_DB, Track};

use super::super::view::PlayerView;

impl PlayerView {
    /// 当前在监听的那条轨。输入只有一路，所以最多一条。
    fn monitored_track(&self) -> Option<&Track> {
        self.project
            .tracks
            .iter()
            .find(|track| track.monitor && !track.is_bus())
    }

    /// 标题栏上的「监听 x dB」按钮：点开改增益。
    pub(super) fn render_mixer_monitor(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = match self.monitored_track() {
            Some(track) if track.monitor_db <= MIN_GAIN_DB => "监听：静音".to_string(),
            Some(track) => format!("监听 {:.1} dB", track.monitor_db),
            None => "监听 —".to_string(),
        };
        Button::new("daw-mixer-monitor-gain")
            .small()
            .compact()
            .ghost()
            .label(label)
            .tooltip(
                "软件监听只有一路输入，所以增益只有一个；拉到下限等于静音，0 dB 是防啸叫的硬上限",
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_monitor_gain_dialog(window, cx)))
            .into_any_element()
    }

    fn open_monitor_gain_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(track) = self.monitored_track() else {
            self.edit_notice("先点某条音频轨上的「听」，才有监听增益可调", cx);
            return;
        };
        let track_id = track.id;
        let current = track.monitor_db;
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{current:.1}"))
                .placeholder("dB，例如 -6")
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
                .title("监听增益")
                .description(format!(
                    "软件监听只有一路输入，所以这里只有一个增益：{MIN_GAIN_DB:.0} 到 {MAX_MONITOR_DB:.0} dB。\
                     拉到 {MIN_GAIN_DB:.0} dB 等于静音；0 dB 是硬上限，推高了串回麦克风就会啸叫。"
                ))
                .ok_text("应用")
                .cancel_text("取消")
                .child(Input::new(&input))
                .on_ok({
                    let view = view.clone();
                    let input = input.clone();
                    move |_, _, cx| {
                        let text = input.read(cx).value().trim().to_string();
                        let Ok(value) = text.parse::<f32>() else {
                            return false;
                        };
                        let Some(view) = view.upgrade() else {
                            return true;
                        };
                        // 越界时视图只提示不写值，输入框也留着，让用户就地改。
                        let in_range =
                            value.is_finite() && (MIN_GAIN_DB..=MAX_MONITOR_DB).contains(&value);
                        view.update(cx, |this, cx| {
                            this.set_track_monitor_db(track_id, value, cx);
                        });
                        in_range
                    }
                })
        });
    }

    /// 写监听增益。越界只提示不写：钳住数值会让人以为「设好了」，其实听到的是别的值。
    pub(crate) fn set_track_monitor_db(&mut self, track_id: u64, db: f32, cx: &mut Context<Self>) {
        if !db.is_finite() || db > MAX_MONITOR_DB {
            self.edit_notice(
                format!("监听增益上限 {MAX_MONITOR_DB:.0} dB：再高就会啸叫"),
                cx,
            );
            return;
        }
        if db < MIN_GAIN_DB {
            self.edit_notice(
                format!("监听增益范围 {MIN_GAIN_DB:.0} 到 {MAX_MONITOR_DB:.0} dB"),
                cx,
            );
            return;
        }
        let Some(track) = self.project.track(track_id) else {
            return;
        };
        if (track.monitor_db - db).abs() < 1e-3 {
            return;
        }

        self.push_undo();
        if let Some(track) = self.project.track_mut(track_id) {
            track.monitor_db = db;
        }
        self.sync_project();
        let text = if db <= MIN_GAIN_DB {
            "监听增益：静音".to_string()
        } else {
            format!("监听增益：{db:.1} dB")
        };
        self.edit_notice(text, cx);
    }
}
