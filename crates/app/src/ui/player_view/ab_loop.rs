//! A/B 重复：把当前播放位置记成 A / B 两点，播到 B 就回到 A。
//!
//! 界面只负责记住「用户在哪个位置按的键」并给出提示；真正的循环判断在解码线程里
//! （`ngy_audio_engine::Player::set_ab_loop`），所以 `tick` 不参与循环，也不会因为
//! 界面刷新间隔而多放一截。

use std::time::Instant;

use gpui_kit::*;

use super::seek::format_time;
use super::timeline::ViewMode;
use super::view::PlayerView;

/// 两点之间至少要隔这么长（秒）。再短的区间听起来只是一段嗡嗡声。
const MIN_SPAN: f64 = 0.1;

/// A/B 区间里的两头。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AbPoint {
    A,
    B,
}

impl PlayerView {
    /// 当前生效的 A/B 区间（秒）。两点没齐或顺序不对时是 `None`。
    pub(super) fn ab_loop_range(&self) -> Option<(f64, f64)> {
        match (self.ab_start, self.ab_end) {
            (Some(start), Some(end)) if end - start >= MIN_SPAN => Some((start, end)),
            _ => None,
        }
    }

    /// 把当前播放位置记成 A 点或 B 点；两点齐了循环立刻开始。
    pub(super) fn set_ab_point(&mut self, point: AbPoint, cx: &mut Context<Self>) {
        if self.mode == ViewMode::Timeline {
            // 时间线有自己的选区循环，两套循环同时改播放位置会互相打架。
            self.daw_notice = Some(("多轨视图请用标尺选区循环（L）".to_string(), Instant::now()));
            cx.notify();
            return;
        }
        let Some(position) = self.snapshot.as_ref().map(|snapshot| snapshot.position) else {
            self.notice = Some(("先播放一首曲目，再设置 A/B 点".into(), Instant::now()));
            cx.notify();
            return;
        };

        let text = match point {
            AbPoint::A => {
                self.ab_start = Some(position);
                // 落到原 B 点上或之后的 A 点会让区间失效：把 B 丢掉，等用户重设。
                if self.ab_end.is_some_and(|end| end - position < MIN_SPAN) {
                    self.ab_end = None;
                    format!(
                        "A 点：{}；原 B 点在它前面，请重新按 Shift+B",
                        format_time(position)
                    )
                } else {
                    self.ab_summary(position)
                }
            }
            AbPoint::B => match self.ab_start {
                None => "先按 Shift+A 设置 A 点".to_string(),
                Some(start) if position - start < MIN_SPAN => {
                    format!("B 点要落在 A 点（{}）之后", format_time(start))
                }
                Some(start) => {
                    self.ab_end = Some(position);
                    self.ab_summary(start)
                }
            },
        };

        let range = self.ab_loop_range();
        if let Some(player) = &self.player {
            player.set_ab_loop(range);
        }
        self.notice = Some((text, Instant::now()));
        cx.notify();
    }

    /// 关掉 A/B 重复并丢掉两点。
    pub(super) fn clear_ab_loop(&mut self, cx: &mut Context<Self>) {
        let had_points = self.ab_start.is_some() || self.ab_end.is_some();
        self.reset_ab_loop();
        if had_points {
            self.notice = Some(("已关闭 A/B 重复".into(), Instant::now()));
        }
        cx.notify();
    }

    /// 换曲时静默丢掉 A/B 点：它们是「这一首」上的位置，不该带到下一首。
    pub(super) fn reset_ab_loop(&mut self) {
        if self.ab_start.is_none() && self.ab_end.is_none() {
            return;
        }
        self.ab_start = None;
        self.ab_end = None;
        if let Some(player) = &self.player {
            player.set_ab_loop(None);
        }
    }

    /// 菜单里那一行文案：说清点在哪、还差什么。`just_set` 是刚设置的 A 点。
    pub(super) fn ab_menu_label(&self, point: AbPoint) -> String {
        let (own, other) = match point {
            AbPoint::A => (self.ab_start, self.ab_end),
            AbPoint::B => (self.ab_end, self.ab_start),
        };
        let verb = if own.is_some() { "重设" } else { "设为" };
        match (own, other) {
            (Some(value), _) => format!("{verb} {point} 点（当前 {}）", format_time(value)),
            (None, Some(other_value)) => format!(
                "{verb} {point} 点（另一头 {}，当前 {}）",
                point.other(),
                format_time(other_value)
            ),
            (None, None) => format!("{verb} {point} 点"),
        }
    }

    /// 一句能把当前状态说圆的文案：两点齐了报区间，只设了 A 点就提示下一步。
    fn ab_summary(&self, a_point: f64) -> String {
        match self.ab_loop_range() {
            Some((start, end)) => {
                format!("A/B 重复：{} – {}", format_time(start), format_time(end))
            }
            None => format!(
                "A 点：{}；再按 Shift+B 把当前位置设为 B 点",
                format_time(a_point)
            ),
        }
    }
}

impl AbPoint {
    /// 另一头：菜单文案里说「另一头 B」比说「另一点」清楚。
    fn other(self) -> &'static str {
        match self {
            AbPoint::A => "B",
            AbPoint::B => "A",
        }
    }
}

impl std::fmt::Display for AbPoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AbPoint::A => "A",
            AbPoint::B => "B",
        })
    }
}
