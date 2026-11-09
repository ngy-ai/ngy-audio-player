//! 片段增益包络：在片段内部随时间改变音量。
//!
//! 点存成「相对片段起点的帧 + 系数」，界面按 dB 输入、按系数落库。
//! 既有「在播放头处设一点 / 清除整条」两个入口，片段里画折线；折线上每个点
//! 还能直接拖：横向改位置、纵向改增益，拖出片段上下边界则删掉这个点。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{Clip, EnvelopePoint, MAX_ENVELOPE, db_to_factor};
use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::view::PlayerView;

/// 包络点方块的边长 / 半边长。10px 才够点中，又不会盖住整条折线。
const HANDLE_SIZE: f32 = 10.0;
const HANDLE_HALF: f32 = HANDLE_SIZE / 2.0;
/// 纵向拖出片段这么远就算「删掉这个点」。
const DELETE_MARGIN: f32 = 24.0;

/// 拖一个包络点时带的数据。
///
/// `at` 是松手时**轨道行内**的坐标，由行上的 `on_drag_move` 持续更新；拖出片段
/// 高度也不会丢落点。`applied` 防止行与片段上的多个 `on_drop` 重复改工程。
#[derive(Clone)]
pub(crate) struct EnvelopeDrag {
    pub(crate) clip_id: u64,
    pub(crate) index: usize,
    pub(crate) clip_left: f32,
    pub(crate) clip_top: f32,
    pub(crate) clip_width: f32,
    pub(crate) clip_height: f32,
    /// 抓取点在方块内的坐标，松手时减掉它，点才不会跳到光标中心。
    pub(crate) grab: Rc<Cell<(f32, f32)>>,
    pub(crate) at: Rc<Cell<Option<(f32, f32)>>>,
    pub(crate) applied: Rc<Cell<bool>>,
}

impl EnvelopeDrag {
    pub(crate) fn new(
        clip_id: u64,
        index: usize,
        clip_left: f32,
        clip_top: f32,
        clip_width: f32,
        clip_height: f32,
    ) -> Self {
        Self {
            clip_id,
            index,
            clip_left,
            clip_top,
            clip_width,
            clip_height,
            grab: Rc::new(Cell::new((HANDLE_HALF, HANDLE_HALF))),
            at: Rc::new(Cell::new(None)),
            applied: Rc::new(Cell::new(false)),
        }
    }
}

impl Render for EnvelopeDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child("包络点")
    }
}

/// 片段内像素 → (相对片段起点的帧, 增益系数)。
///
/// 和折线的画法严格对称：x 按片段长度归一化，y 按 `MAX_ENVELOPE` 归一化。
/// 纯函数，拖点换算不依赖窗口，能直接单测。
fn envelope_target(x: f32, y: f32, width: f32, height: f32, length: Frames) -> (Frames, f32) {
    let t = (x / width.max(1.0)).clamp(0.0, 1.0);
    let position = (t as f64 * length as f64).round() as Frames;
    let value = (MAX_ENVELOPE * (1.0 - y / height.max(1.0))).clamp(0.0, MAX_ENVELOPE);
    (position, value)
}

/// 画折线上的可拖动方块。返回一组绝对定位元素，直接挂到片段 div 上，
/// 不铺一层全尺寸遮罩，免得把片段自己的拖动 / 右键菜单挡住。
pub(crate) fn render_envelope_handles(
    clip: &Clip,
    width: f32,
    height: f32,
    clip_left: f32,
    clip_top: f32,
    cx: &mut Context<PlayerView>,
) -> Vec<AnyElement> {
    let primary = cx.theme().primary;
    let background = cx.theme().background;
    let length = clip.length.max(1) as f32;
    clip.envelope
        .iter()
        .enumerate()
        .map(|(index, point)| {
            let x = width * (point.position as f32 / length);
            let y = height * (1.0 - point.value / MAX_ENVELOPE);
            let left = (x - HANDLE_HALF).clamp(0.0, (width - HANDLE_SIZE).max(0.0));
            let top = (y - HANDLE_HALF).clamp(0.0, (height - HANDLE_SIZE).max(0.0));
            div()
                .id(format!("daw-envelope-point:{}:{index}", clip.id))
                .test_support()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(HANDLE_SIZE))
                .h(px(HANDLE_SIZE))
                .rounded_md()
                .border_1()
                .border_color(primary)
                .bg(background)
                .cursor_pointer()
                .on_drag(
                    EnvelopeDrag::new(clip.id, index, clip_left, clip_top, width, height),
                    move |drag, position, _, cx| {
                        drag.grab
                            .set((f32::from(position.x), f32::from(position.y)));
                        cx.new(|_| drag.clone())
                    },
                )
                .into_any_element()
        })
        .collect()
}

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
        let playhead = self.playhead_frames().unwrap_or(0);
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

impl PlayerView {
    /// 松手：把拖拽落点换算成帧 / 系数，或按「拖出边界」删掉这个点。
    ///
    /// 行内坐标先减片段左上角与抓取偏移，得到片段内光标位置；再加回半个方块，
    /// 才是点中心。和 `render_envelope_handles` 的定位严格对称。
    pub(super) fn apply_envelope_drop(&mut self, drag: &EnvelopeDrag, cx: &mut Context<Self>) {
        if drag.applied.replace(true) {
            return;
        }
        let Some((row_x, row_y)) = drag.at.get() else {
            return;
        };
        let (gx, gy) = drag.grab.get();
        let x = row_x - drag.clip_left - gx + HANDLE_HALF;
        let y = row_y - drag.clip_top - gy + HANDLE_HALF;
        if y < -DELETE_MARGIN || y > drag.clip_height + DELETE_MARGIN {
            self.remove_envelope_point(drag.clip_id, drag.index, cx);
            return;
        }
        let Some(clip) = self.project.clip(drag.clip_id) else {
            return;
        };
        let length = clip.length;
        if length == 0 {
            return;
        }
        let (position, value) = envelope_target(x, y, drag.clip_width, drag.clip_height, length);
        self.move_envelope_point(drag.clip_id, drag.index, position, value, cx);
    }

    /// 先删旧点再按新位置插入：拖过相邻点时仍保持有序（求值是二分）。
    fn move_envelope_point(
        &mut self,
        clip_id: u64,
        index: usize,
        position: Frames,
        value: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(old) = self
            .project
            .clip(clip_id)
            .and_then(|clip| clip.envelope.get(index))
            .copied()
        else {
            return;
        };
        if old.position == position && (old.value - value).abs() < 1e-3 {
            return;
        }
        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.envelope.remove(index);
            let point = EnvelopePoint::new(position, value);
            match clip
                .envelope
                .binary_search_by_key(&position, |item| item.position)
            {
                Ok(at) => clip.envelope[at] = point,
                Err(at) => clip.envelope.insert(at, point),
            }
        }
        // 包络是纯系数，混音器就地更新，不重建解码器。
        self.sync_project();
        self.edit_notice(
            format!(
                "包络点：{:.2} 秒 {:.1} dB",
                frames_to_seconds(position, self.project.sample_rate),
                factor_to_db(value)
            ),
            cx,
        );
    }

    fn remove_envelope_point(&mut self, clip_id: u64, index: usize, cx: &mut Context<Self>) {
        if self
            .project
            .clip(clip_id)
            .is_none_or(|clip| index >= clip.envelope.len())
        {
            return;
        }
        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.envelope.remove(index);
        }
        self.sync_project();
        self.edit_notice("已删除包络点", cx);
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;

    #[test]
    fn pixel_to_frame_and_gain_is_the_inverse_of_the_polyline() {
        let length = 48_000;
        let (width, height) = (200.0, 64.0);

        // 中间：帧是长度一半，增益是上限一半（= 1.0，不增不减）。
        let (position, value) = envelope_target(width / 2.0, height / 2.0, width, height, length);
        assert_eq!(position, length / 2);
        assert!((value - 1.0).abs() < 1e-6, "中点该是 0 dB：{value}");

        // 顶 = 上限，底 = 静音；横向越界夹到片段两端。
        assert_eq!(
            envelope_target(0.0, 0.0, width, height, length).1,
            MAX_ENVELOPE
        );
        assert_eq!(envelope_target(0.0, height, width, height, length).1, 0.0);
        assert_eq!(envelope_target(-50.0, 0.0, width, height, length).0, 0);
        assert_eq!(
            envelope_target(width * 2.0, 0.0, width, height, length).0,
            length
        );
    }
}
