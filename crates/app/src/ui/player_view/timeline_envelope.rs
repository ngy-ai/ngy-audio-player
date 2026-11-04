//! 片段增益包络：在片段内部随时间改变音量。
//!
//! 点存成「相对片段起点的帧 + 系数」，界面按 dB 输入、按系数落库。
//! 拖点编辑还没做：先给「在播放头处设一点 / 清除整条」两个入口，
//! 片段里画出来的折线让人看得见改了什么。

use std::cell::Cell;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{EnvelopePoint, MAX_ENVELOPE, db_to_factor};
use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::view::PlayerView;

impl PlayerView {
    /// 在播放头处设一个包络点。位置与增益都能改，同一个位置会被覆盖。
    pub(super) fn open_envelope_dialog(
        &mut self,
        clip_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let length = clip.length;
        if length == 0 {
            self.daw_notice = Some(("片段还没有长度，设不了包络".into(), Instant::now()));
            cx.notify();
            return;
        }

        // 默认落在播放头（夹在片段内），增益取该处现在的值，改起来最省事。
        let playhead = self.playhead_frame();
        let local = playhead.saturating_sub(clip.start).min(length);
        let current = clip.envelope_factor(local);
        let longest = frames_to_seconds(length, rate);

        let position_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{:.3}", frames_to_seconds(local, rate)))
                .placeholder("相对片段起点的秒数")
        });
        let gain_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{:.1}", factor_to_db(current)))
                .placeholder("dB")
        });
        // builder 可能被重复调用；聚焦只做一次，否则会把焦点从输入框抢走。
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                position_input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title("设置包络点")
                .description(format!(
                    "位置相对片段起点，0 – {longest:.3} 秒；增益上限 {:.1} dB。同一个位置会被覆盖。",
                    factor_to_db(MAX_ENVELOPE)
                ))
                .ok_text("应用")
                .cancel_text("取消")
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child("位置（秒）"))
                        .child(Input::new(&position_input))
                        .child(div().text_sm().child("增益（dB）"))
                        .child(Input::new(&gain_input)),
                )
                .on_ok({
                    let position_input = position_input.clone();
                    let gain_input = gain_input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let position = position_input.read(cx).value().trim().to_string();
                        let gain = gain_input.read(cx).value().trim().to_string();
                        let (Ok(seconds), Ok(db)) = (position.parse::<f64>(), gain.parse::<f32>())
                        else {
                            // 返回 false：不关对话框，让用户接着改。
                            return false;
                        };
                        if !seconds.is_finite() || seconds < 0.0 || !db.is_finite() {
                            return false;
                        }
                        let frames = seconds_to_frames(seconds, rate).min(length);
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.set_envelope_point(clip_id, frames, db_to_envelope(db), cx);
                            });
                        }
                        true
                    }
                })
        });
    }

    /// 删掉整条包络：音量回到「不随时间变化」。
    pub(super) fn clear_clip_envelope(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        if clip.envelope.is_empty() {
            return;
        }

        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.envelope.clear();
        }
        // 包络是纯数据，混音器就地更新，不重建解码器。
        self.sync_project();
        self.daw_notice = Some(("已清除片段包络".into(), Instant::now()));
        cx.notify();
    }

    /// 包络点的唯一写入口：压撤销 → 插入或覆盖 → 同步引擎 → 提示。
    fn set_envelope_point(
        &mut self,
        clip_id: u64,
        position: Frames,
        value: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let position = position.min(clip.length);

        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            let point = EnvelopePoint::new(position, value);
            // 保持按位置有序：求值是二分，顺序错了就全错。
            match clip
                .envelope
                .binary_search_by_key(&position, |item| item.position)
            {
                Ok(index) => clip.envelope[index] = point,
                Err(index) => clip.envelope.insert(index, point),
            }
        }
        self.sync_project();
        self.daw_notice = Some((
            format!(
                "包络点：{:.2} 秒 {:.1} dB",
                frames_to_seconds(position, self.project.sample_rate),
                factor_to_db(value)
            ),
            Instant::now(),
        ));
        cx.notify();
    }

    /// 播放头在工程里的帧位置。没有引擎时按 0 处理。
    fn playhead_frame(&self) -> Frames {
        self.daw
            .as_ref()
            .map(|engine| seconds_to_frames(engine.position_seconds(), self.project.sample_rate))
            .unwrap_or(0)
    }
}

/// 系数 → dB。0 直接给 -96 dB，不去取 `log10(0)`。
fn factor_to_db(factor: f32) -> f32 {
    if factor <= 1e-5 {
        -96.0
    } else {
        20.0 * factor.log10()
    }
}

/// dB → 系数，夹在 0..上限：用户敲 +40 dB 也不该把包络推到爆。
fn db_to_envelope(db: f32) -> f32 {
    db_to_factor(db).clamp(0.0, MAX_ENVELOPE)
}
