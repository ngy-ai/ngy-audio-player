//! 标尺上的导出区间：拖选、键盘微调、精确输入。
//!
//! 区间一律存工程帧；像素只在「鼠标落在哪」这一层出现，
//! 换算早了会在缩放后对不上刻度。

use std::cell::Cell;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::super::view::PlayerView;

impl PlayerView {
    /// 拖动中更新选区。`canvas_left` 与 `current` 都是窗口横坐标：
    /// 按下点也按窗口坐标存着，减掉画布左边缘才是画布内像素。
    pub(in crate::ui::player_view) fn drag_export_range(
        &mut self,
        canvas_left: f32,
        current: f32,
        fine: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = self.range_anchor else {
            return;
        };
        self.set_export_range(anchor - canvas_left, current - canvas_left, !fine, cx);
    }

    /// 标尺上的两个横坐标（画布内像素）→ 工程帧区间。拖动中每一帧都会调用。
    pub(in crate::ui::player_view) fn set_export_range(
        &mut self,
        from: f32,
        to: f32,
        snap: bool,
        cx: &mut Context<Self>,
    ) {
        // 吸附点：标记在前，片段首尾在后；整秒网格由换算函数补上，不必逐秒存一份。
        // 距离相同时 `snap_frame` 会留先出现的那个，所以标记能压过整秒与片段边界。
        let boundaries: Vec<Frames> = self
            .project
            .markers
            .iter()
            .map(|marker| marker.position)
            .chain(
                self.project
                    .tracks
                    .iter()
                    .flat_map(|track| track.clips.iter())
                    .flat_map(|clip| [clip.start, clip.end()]),
            )
            .collect();
        let next = range_from_pixels(
            from,
            to,
            self.timeline_zoom,
            self.project.sample_rate,
            self.project.length(),
            &boundaries,
            snap,
        );
        if next != self.export_range {
            if next.is_some() {
                self.mark_selection_loop_dirty();
            } else {
                self.stop_selection_loop();
            }
        }
        self.export_range = next;
        cx.notify();
    }

    /// 键盘微调选区的一端。`move_end` 为假时调起点，为真时调终点。
    pub(in crate::ui::player_view) fn nudge_export_range(
        &mut self,
        move_end: bool,
        steps: i32,
        cx: &mut Context<Self>,
    ) {
        let Some(range) = self.export_range else {
            return;
        };
        let rate = self.project.sample_rate;
        let next = nudge_range(range, move_end, steps, rate, self.project.length());
        if next == range {
            return;
        }
        self.mark_selection_loop_dirty();
        self.export_range = Some(next);
        self.apply_selection_loop(cx);
        self.export_notice(format!(
            "导出区间：{:.3} – {:.3} 秒",
            frames_to_seconds(next.0, rate),
            frames_to_seconds(next.1, rate)
        ));
        cx.notify();
    }

    pub(in crate::ui::player_view) fn clear_export_range(&mut self, cx: &mut Context<Self>) {
        if self.export_range.take().is_some() {
            self.stop_selection_loop();
            self.export_notice("已清除导出区间".into());
            cx.notify();
        }
    }

    /// 用秒数精确设置两端；没框选时默认填整份工程。
    pub(in crate::ui::player_view) fn open_export_range_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        let length = self.project.length();
        if length == 0 {
            self.export_notice("工程里还没有片段，无法设置导出区间".into());
            cx.notify();
            return;
        }
        let (start, end) = self.export_range.unwrap_or((0, length));
        let start_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{:.6}", frames_to_seconds(start, rate)))
                .placeholder("起点，例如 1.25")
        });
        let end_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{:.6}", frames_to_seconds(end, rate)))
                .placeholder("终点，例如 12.50")
        });
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                start_input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title("设置导出区间")
                .description(format!(
                    "输入起点和终点（秒），范围 0 – {:.3}，终点必须晚于起点。",
                    frames_to_seconds(length, rate)
                ))
                .ok_text("应用")
                .cancel_text("取消")
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child("起点（秒）"))
                        .child(Input::new(&start_input))
                        .child(div().text_sm().child("终点（秒）"))
                        .child(Input::new(&end_input)),
                )
                .on_ok({
                    let start_input = start_input.clone();
                    let end_input = end_input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let start = start_input.read(cx).value().trim().to_string();
                        let end = end_input.read(cx).value().trim().to_string();
                        let Some(range) = range_from_seconds(&start, &end, rate, length) else {
                            // 输入无效时保留对话框和原文，用户接着改即可。
                            return false;
                        };
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.mark_selection_loop_dirty();
                                this.export_range = Some(range);
                                this.apply_selection_loop(cx);
                                this.export_notice(format!(
                                    "导出区间：{:.3} – {:.3} 秒",
                                    frames_to_seconds(range.0, rate),
                                    frames_to_seconds(range.1, rate)
                                ));
                                cx.notify();
                            });
                        }
                        true
                    }
                })
        });
    }
}

/// 指针离吸附点在这个像素距离内才吸过去；换算成时间后随缩放变化。
const RANGE_SNAP_PIXELS: f32 = 8.0;

/// 标尺上的两个横坐标 → 工程帧区间。
///
/// 先换算成帧再夹住工程长度：夹在像素上会让放大后的选区对不上刻度。
/// 拖一下就几十像素，短于 50 ms 的区间没有意义，直接当作没选。
pub(super) fn range_from_pixels(
    from: f32,
    to: f32,
    zoom: f32,
    rate: u32,
    length: Frames,
    boundaries: &[Frames],
    snap: bool,
) -> Option<(Frames, Frames)> {
    let zoom = zoom.max(1.0);
    let mut start = seconds_to_frames((from.min(to).max(0.0) / zoom) as f64, rate);
    let mut end = seconds_to_frames((from.max(to).max(0.0) / zoom) as f64, rate);
    if snap {
        start = snap_frame(start, zoom, rate, boundaries);
        end = snap_frame(end, zoom, rate, boundaries);
    }
    let end = end.min(length);
    let start = start.min(end);
    (end.saturating_sub(start) >= rate as u64 / 20).then_some((start, end))
}

/// 在最近整秒与片段边界里找吸附点，距离相同则保持迭代顺序也没关系。
fn snap_frame(frames: Frames, zoom: f32, rate: u32, boundaries: &[Frames]) -> Frames {
    let tolerance = seconds_to_frames((RANGE_SNAP_PIXELS / zoom.max(1.0)) as f64, rate);
    let whole_second = seconds_to_frames(frames_to_seconds(frames, rate).round(), rate);
    boundaries
        .iter()
        .copied()
        .chain(std::iter::once(whole_second))
        .filter(|point| point.abs_diff(frames) <= tolerance)
        .min_by_key(|point| point.abs_diff(frames))
        .unwrap_or(frames)
}

/// 键盘一次移动 10 ms；最终仍按工程帧取整，并至少保留一帧选区。
fn nudge_range(
    range: (Frames, Frames),
    move_end: bool,
    steps: i32,
    rate: u32,
    length: Frames,
) -> (Frames, Frames) {
    let step = (0.01 * rate as f64).round().max(1.0) as Frames;
    let (start, end) = range;
    if move_end {
        (start, nudge_frame(end, steps, step, start + 1, length))
    } else {
        (nudge_frame(start, steps, step, 0, end - 1), end)
    }
}

/// 用饱和运算处理长按和大步数，不让帧数下溢或越过指定边界。
fn nudge_frame(value: Frames, steps: i32, step: Frames, min: Frames, max: Frames) -> Frames {
    let distance = step.saturating_mul(u64::from(steps.unsigned_abs()));
    if steps < 0 {
        value.saturating_sub(distance).max(min)
    } else {
        value.saturating_add(distance).min(max)
    }
}

/// 精确输入先按帧量化，再检查顺序和工程边界；无效输入由调用方留在对话框里改。
pub(super) fn range_from_seconds(
    start: &str,
    end: &str,
    rate: u32,
    length: Frames,
) -> Option<(Frames, Frames)> {
    let start = start.trim().parse::<f64>().ok()?;
    let end = end.trim().parse::<f64>().ok()?;
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return None;
    }
    let start = seconds_to_frames(start, rate);
    let end = seconds_to_frames(end, rate);
    (start < end && end <= length).then_some((start, end))
}
