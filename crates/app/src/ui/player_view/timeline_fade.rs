//! 时间线片段的淡入 / 淡出编辑：拖把手、滚轮微调、精确输入。
//!
//! 长度统一以工程帧存储，换算都走 `timeline::fade` 里的纯函数。

use std::cell::Cell;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::timeline::{FadeEdge, fade_frames_from, frames_at_pixels};
use super::view::PlayerView;

/// 滚轮一格、方向微调一步的长度。
const NUDGE_SECONDS: f64 = 0.01;

impl PlayerView {
    /// 轨道行像素 → 淡化长度。
    ///
    /// 把手落点先换成绝对帧，再走与片段拖动同一套吸附上下文（标记 / 片段首尾 /
    /// 播放头 / 整秒 / 零交叉）；没吸到任何目标时才退回 10 ms 网格，免得长度带一串
    /// 没意义的零头。吸到的位置不能被网格再挪走，否则「吸到标记」会变成「吸到标记附近」。
    fn fade_frames_at(&self, clip_id: u64, edge: FadeEdge, x: f32, fine: bool) -> Frames {
        let Some(clip) = self.project.clip(clip_id) else {
            return 0;
        };
        let rate = self.project.sample_rate;
        let raw = frames_at_pixels(x, self.timeline_zoom, rate).clamp(clip.start, clip.end());
        let snapped = self.snap_frame(raw, None, fine);
        // 关掉吸附开关时与片段拖动一致：既不对齐目标，也不套网格。
        let grid = self.timeline_snap && !fine && snapped.target.is_none();
        fade_frames_from(edge, snapped.position, clip.start, clip.end(), rate, grid)
    }

    /// 拖动淡入 / 淡出把手时的实时长度。
    ///
    /// 只更新提示，不写工程：拖动中每动一下就压一次撤销栈，历史会被撑爆。
    /// `fine` 为真（按住 `Shift`）时不做吸附，才拖得动小数点后的差别。
    pub(super) fn preview_fade(
        &mut self,
        clip_id: u64,
        edge: FadeEdge,
        x: f32,
        fine: bool,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        if self.project.clip(clip_id).is_none() {
            return;
        }
        let frames = self.fade_frames_at(clip_id, edge, x, fine);
        self.daw_notice = Some((
            format!(
                "{}：{:.2} 秒{}",
                edge.label(),
                frames_to_seconds(frames, rate),
                if fine {
                    "（细调）"
                } else {
                    "（松手生效）"
                }
            ),
            Instant::now(),
        ));
        cx.notify();
    }

    /// 把淡入 / 淡出把手拖到轨道行的 `x` 像素处。
    ///
    /// 淡入量 = 鼠标到片段左边的距离，淡出量 = 鼠标到右边的距离，都夹在片段长度内。
    pub(super) fn drop_fade(
        &mut self,
        clip_id: u64,
        edge: FadeEdge,
        x: f32,
        fine: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let frames = self.fade_frames_at(clip_id, edge, x, fine);

        // 拖回原位不该产生一步空撤销，也不该白刷一遍混音参数。
        let current = match edge {
            FadeEdge::In => clip.fade_in,
            FadeEdge::Out => clip.fade_out,
        };
        if frames == current {
            return;
        }

        self.set_fade(clip_id, edge, frames, cx);
    }

    /// 滚轮微调：一格 ±[`NUDGE_SECONDS`]，夹在 `[0, 片段长度]`。
    pub(super) fn nudge_fade(
        &mut self,
        clip_id: u64,
        edge: FadeEdge,
        steps: i32,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let step = (NUDGE_SECONDS * rate as f64).round() as Frames;
        let current = match edge {
            FadeEdge::In => clip.fade_in,
            FadeEdge::Out => clip.fade_out,
        };
        let next =
            (current as i64 + step as i64 * steps as i64).clamp(0, clip.length as i64) as Frames;
        if next == current {
            return;
        }

        self.set_fade(clip_id, edge, next, cx);
    }

    /// 精确输入淡化长度（秒）。拖动只能拖个大概，这里敲数字。
    pub(super) fn open_fade_dialog(
        &mut self,
        clip_id: u64,
        edge: FadeEdge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let current = match edge {
            FadeEdge::In => clip.fade_in,
            FadeEdge::Out => clip.fade_out,
        };
        let length = clip.length;
        let initial = format!("{:.2}", frames_to_seconds(current, rate));
        let longest = frames_to_seconds(length, rate);
        let label = edge.label();

        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial)
                .placeholder("秒，例如 1.25")
        });
        // builder 可能被重复调用；聚焦只做一次，否则会把焦点从输入框抢走。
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
                .title(format!("设置{label}"))
                .description(format!(
                    "输入秒数，0 表示不要{label}。最长 {longest:.2} 秒。"
                ))
                .ok_text("应用")
                .cancel_text("取消")
                .child(Input::new(&input))
                .on_ok({
                    let input = input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let text = input.read(cx).value().trim().to_string();
                        let Ok(seconds) = text.parse::<f64>() else {
                            // 返回 false：不关对话框，让用户接着改。
                            return false;
                        };
                        let frames = seconds_to_frames(seconds.max(0.0), rate).min(length);
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.set_fade(clip_id, edge, frames, cx);
                            });
                        }
                        true
                    }
                })
        });
    }

    /// 淡化长度的唯一写入口：压撤销 → 写值 → 同步引擎 → 提示。
    pub(super) fn set_fade(
        &mut self,
        clip_id: u64,
        edge: FadeEdge,
        frames: Frames,
        cx: &mut Context<Self>,
    ) {
        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            match edge {
                FadeEdge::In => clip.fade_in = frames,
                FadeEdge::Out => clip.fade_out = frames,
            }
        }
        // 只改淡化长度，混音器会走「结构没变」的快路径，不重建解码器。
        self.sync_project();
        self.daw_notice = Some((
            format!(
                "{}：{:.2} 秒",
                edge.label(),
                frames_to_seconds(frames, self.project.sample_rate)
            ),
            Instant::now(),
        ));
        cx.notify();
    }

    /// 淡化曲线在三种之间轮换：右键菜单点一次换一种。
    ///
    /// 曲线只管手设的淡入淡出，重叠区的自动交叉固定等功率；
    /// 还没设淡化长度时换了也听不出来，提示里顺带说一句。
    pub(super) fn cycle_fade_curve(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let next = clip.fade_curve.next();
        let has_fades = clip.fade_in > 0 || clip.fade_out > 0;

        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.fade_curve = next;
        }
        // 曲线是纯系数，混音器走「结构没变」的快路径，不重建解码器。
        self.sync_project();
        self.daw_notice = Some((
            if has_fades {
                format!("淡化曲线：{}", next.label())
            } else {
                format!("淡化曲线：{}（还没设淡化长度）", next.label())
            },
            Instant::now(),
        ));
        cx.notify();
    }
}
