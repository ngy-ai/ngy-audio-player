//! 通道条上的电平表：读数、保持、削波指示与推子前 / 后切换。
//!
//! 内核只给线性幅度，而且读一次清零一次。dB 换算、回落速度、保持时间都留在
//! 界面这一侧：这些是「看起来对不对」的问题，不该让混音线程跟着界面帧率走。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_daw::engine::MeterFrame;

use super::super::view::PlayerView;
use super::FADER_HEIGHT;

/// 表的最低刻度。低于它按静止处理，不再往下算。
pub(super) const FLOOR_DB: f32 = -60.0;
/// 表宽。再宽就挤掉推子，再窄看不出变化。
const METER_WIDTH: f32 = 6.0;
/// 峰值保持多久再开始回落。
const HOLD: Duration = Duration::from_millis(1_200);
/// 回落速度：每秒 24 dB，比真实表慢一点，但看得清。
const FALL_DB_PER_SEC: f32 = 24.0;
/// 超过这个电平就用告警色：再往上就该削波了。
const WARN_DB: f32 = -3.0;

/// 幅度 → dBFS。0 与负数（静音）统一压到表底。
pub(super) fn amplitude_db(amplitude: f32) -> f32 {
    if amplitude <= 0.0 {
        return FLOOR_DB;
    }
    (20.0 * amplitude.log10()).clamp(FLOOR_DB, 6.0)
}

/// dBFS → 柱子高度比例（0 = 表底，1 = 0 dBFS）。
pub(super) fn meter_ratio(db: f32) -> f32 {
    ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

/// 一只表的显示状态：当前峰值与保持值。
#[derive(Debug, Clone, Copy)]
pub(super) struct LevelHold {
    db: f32,
    hold_db: f32,
    hold_at: Option<Instant>,
    at: Option<Instant>,
}

impl Default for LevelHold {
    fn default() -> Self {
        Self {
            db: FLOOR_DB,
            hold_db: FLOOR_DB,
            hold_at: None,
            at: None,
        }
    }
}

impl LevelHold {
    /// 新峰值直接顶上去（起音不延迟），之后按固定斜率回落。
    ///
    /// `hold` 停在最高点一会儿再落：峰值一闪而过时，人眼抓不住。
    pub(super) fn update(&mut self, amplitude: f32, now: Instant) {
        let fall = self.at.map_or(0.0, |previous| {
            now.saturating_duration_since(previous).as_secs_f32()
        }) * FALL_DB_PER_SEC;
        self.at = Some(now);

        let incoming = amplitude_db(amplitude);
        self.db = (self.db - fall).max(incoming).max(FLOOR_DB);

        if incoming >= self.hold_db {
            self.hold_db = incoming;
            self.hold_at = Some(now);
            return;
        }
        let holding = self
            .hold_at
            .is_some_and(|at| now.saturating_duration_since(at) < HOLD);
        if !holding {
            self.hold_db = (self.hold_db - fall).max(self.db).max(FLOOR_DB);
        }
    }

    pub(super) fn db(&self) -> f32 {
        self.db
    }

    pub(super) fn hold_db(&self) -> f32 {
        self.hold_db
    }
}

/// 推子前或推子后的一侧。
#[derive(Default)]
struct Side {
    level: LevelHold,
    clips: u32,
}

/// 一条通道的两侧。削波计数各记各的：推子前越界说明素材过载，
/// 推子后越界才是推子推太高，两种事的处理办法完全不同。
#[derive(Default)]
struct MeterChannel {
    pre: Side,
    post: Side,
}

impl MeterChannel {
    fn update(&mut self, pre: f32, post: f32, pre_clips: u32, post_clips: u32, now: Instant) {
        self.pre.level.update(pre, now);
        self.pre.clips = self.pre.clips.saturating_add(pre_clips);
        self.post.level.update(post, now);
        self.post.clips = self.post.clips.saturating_add(post_clips);
    }

    fn side(&self, pre_fader: bool) -> &Side {
        if pre_fader { &self.pre } else { &self.post }
    }
}

/// 一条通道这一刻要给界面看的东西。
#[derive(Debug, Clone, Copy)]
pub(super) struct MeterView {
    pub(super) db: f32,
    pub(super) hold_db: f32,
    pub(super) clips: u32,
}

/// 混音器所有通道的表头状态，外加一个全局的取点开关。
#[derive(Default)]
pub(crate) struct MeterDisplay {
    /// 表接推子前还是推子后。全局一个：两种读数并排会把 112 宽的条挤爆。
    pre_fader: bool,
    channels: HashMap<u64, MeterChannel>,
    master: Side,
}

impl MeterDisplay {
    pub(crate) fn pre_fader(&self) -> bool {
        self.pre_fader
    }

    /// 切推子前 / 后。视图本身不动，读数下一帧自然换成另一侧。
    pub(super) fn toggle_tap(&mut self) {
        self.pre_fader = !self.pre_fader;
    }

    pub(super) fn update(&mut self, frame: &MeterFrame, now: Instant) {
        for level in &frame.tracks {
            self.channels.entry(level.track).or_default().update(
                level.pre,
                level.post,
                level.pre_clips,
                level.post_clips,
                now,
            );
        }
        // 这一帧里没有的轨（刚被删掉、或者混音线程还没重建）照样回落：
        // 停在最后一次读数上会让人以为还在响。
        for (id, channel) in &mut self.channels {
            if !frame.tracks.iter().any(|level| level.track == *id) {
                channel.update(0.0, 0.0, 0, 0, now);
            }
        }
        // 主总线只有一只表：限幅之后真正送出去的那一块。
        self.master.level.update(frame.master, now);
        self.master.clips = self.master.clips.saturating_add(frame.master_clips);
    }

    pub(super) fn view(&self, track: Option<u64>) -> MeterView {
        let side = match track {
            Some(id) => self
                .channels
                .get(&id)
                .map(|channel| channel.side(self.pre_fader)),
            // 主总线只有一只表：限幅之后真正送出去的那一块，推子前后没有意义。
            None => Some(&self.master),
        };
        side.map_or(
            MeterView {
                db: FLOOR_DB,
                hold_db: FLOOR_DB,
                clips: 0,
            },
            |side| MeterView {
                db: side.level.db(),
                hold_db: side.level.hold_db(),
                clips: side.clips,
            },
        )
    }

    /// 用户点掉削波指示。`None` 是主总线。
    pub(super) fn clear_clips(&mut self, track: Option<u64>) {
        match track {
            Some(id) => {
                if let Some(channel) = self.channels.get_mut(&id) {
                    channel.pre.clips = 0;
                    channel.post.clips = 0;
                }
            }
            None => self.master.clips = 0,
        }
    }
}

impl PlayerView {
    /// 每帧从引擎读一次表。只有混音器展开时才调：收起时没必要锁一下表组。
    pub(crate) fn tick_mixer_meters(&mut self, cx: &mut Context<Self>) {
        let frame = self
            .daw
            .as_ref()
            .map(|engine| engine.take_meters())
            .unwrap_or_default();
        self.mixer_meter.update(&frame, Instant::now());
        cx.notify();
    }

    pub(crate) fn toggle_mixer_meter_tap(&mut self, cx: &mut Context<Self>) {
        self.mixer_meter.toggle_tap();
        cx.notify();
    }

    pub(crate) fn clear_mixer_clips(&mut self, track: Option<u64>, cx: &mut Context<Self>) {
        self.mixer_meter.clear_clips(track);
        cx.notify();
    }

    /// 一条通道的表：上边是削波指示（点一下清零），下面是柱子和峰值保持线。
    pub(super) fn render_mixer_meter(
        &self,
        track: Option<u64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (primary, danger, muted, muted_foreground) = (
            theme.primary,
            theme.danger,
            theme.muted,
            theme.muted_foreground,
        );
        let view = self.mixer_meter.view(track);
        let key = track.map_or_else(|| "master".to_string(), |id| id.to_string());
        let clipped = view.clips > 0;
        // 柱子按 dB 画：线性刻度下 -20 dB 只剩 1% 高，看不出增益结构。
        let filled = meter_ratio(view.db) * FADER_HEIGHT;
        let hold_top = (1.0 - meter_ratio(view.hold_db)) * FADER_HEIGHT;

        let mut bar = div()
            .id(format!("daw-mixer-meter:{key}"))
            .test_support()
            .relative()
            .w(px(METER_WIDTH))
            .h(px(FADER_HEIGHT))
            .rounded_sm()
            .bg(muted.opacity(0.35));
        if filled > 0.0 {
            bar = bar.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(filled))
                    .rounded_sm()
                    .bg(if view.db > WARN_DB { danger } else { primary }),
            );
        }
        bar = bar.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(hold_top))
                .h(px(1.0))
                .bg(if view.hold_db > WARN_DB {
                    danger
                } else {
                    primary.opacity(0.8)
                }),
        );

        v_flex()
            .w(px(METER_WIDTH))
            .flex_none()
            .items_center()
            .gap(px(2.0))
            .child(
                // 削波指示。红点留着，用户才知道刚才越界过。
                div()
                    .id(format!("daw-mixer-clip:{key}"))
                    .w(px(METER_WIDTH))
                    .h(px(3.0))
                    .rounded_sm()
                    .when(clipped, |this| this.bg(danger))
                    .when(!clipped, |this| this.bg(muted_foreground.opacity(0.25)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.clear_mixer_clips(track, cx))),
            )
            .child(bar)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // 只导入被测的东西：`use super::*` 会把 `gpui_kit` 的 `test` 宏带进来，
    // 遮蔽内置的 `#[test]`，让用例在不断展开的宏里递归。
    use std::time::{Duration, Instant};

    use ngy_daw::engine::MeterFrame;

    use super::{FLOOR_DB, LevelHold, MeterDisplay, amplitude_db, meter_ratio};

    fn now_after(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn db_conversion_matches_the_usual_scale() {
        assert!((amplitude_db(1.0) - 0.0).abs() < 1e-6);
        assert!((amplitude_db(0.5) - -6.02).abs() < 0.01);
        assert_eq!(amplitude_db(0.0), FLOOR_DB, "静音要落到表底");
        assert_eq!(meter_ratio(FLOOR_DB), 0.0);
        assert!((meter_ratio(0.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_bar_jumps_up_and_falls_back_slowly() {
        let mut level = LevelHold::default();
        let start = Instant::now();
        level.update(0.5, start);
        assert!((level.db() - -6.02).abs() < 0.01, "起音不延迟");
        // 一秒后：没有新信号，按 24 dB/s 落。
        level.update(0.0, now_after(start, 1_000));
        assert!(
            (level.db() - -30.02).abs() < 0.5,
            "一秒应当落 24 dB，实测 {:.2}",
            level.db()
        );
    }

    #[test]
    fn the_hold_line_stays_then_follows_down() {
        let mut level = LevelHold::default();
        let start = Instant::now();
        level.update(0.5, start);
        level.update(0.0, now_after(start, 500));
        assert!((level.hold_db() - -6.02).abs() < 0.01, "保持窗口内不该动");
        level.update(0.0, now_after(start, 2_000));
        assert!(
            level.hold_db() < -6.02,
            "过了保持窗口要跟着落，实测 {:.2}",
            level.hold_db()
        );
    }

    #[test]
    fn switching_the_tap_changes_the_reading_and_clips_are_per_side() {
        let mut display = MeterDisplay::default();
        let start = Instant::now();
        let frame = MeterFrame {
            tracks: vec![ngy_daw::engine::TrackLevel {
                track: 7,
                pre: 0.5,
                post: 0.25,
                pre_clips: 0,
                post_clips: 2,
            }],
            master: 0.25,
            master_clips: 0,
        };
        display.update(&frame, start);

        let post = display.view(Some(7));
        assert!((post.db - -12.04).abs() < 0.05, "默认看推子后");
        assert_eq!(post.clips, 2, "推子后越界两次");

        display.toggle_tap();
        let pre = display.view(Some(7));
        assert!((pre.db - -6.02).abs() < 0.05, "切过去看推子前");
        assert_eq!(pre.clips, 0, "推子前没越界");

        display.clear_clips(Some(7));
        assert_eq!(display.view(Some(7)).clips, 0);
    }

    #[test]
    fn a_track_missing_from_the_frame_falls_back_to_silence() {
        let mut display = MeterDisplay::default();
        let start = Instant::now();
        let level = ngy_daw::engine::TrackLevel {
            track: 3,
            pre: 0.5,
            post: 0.5,
            pre_clips: 0,
            post_clips: 0,
        };
        display.update(
            &MeterFrame {
                tracks: vec![level],
                master: 0.5,
                master_clips: 0,
            },
            start,
        );
        assert!(display.view(Some(3)).db > -7.0);

        display.update(&MeterFrame::default(), now_after(start, 3_000));
        assert_eq!(
            display.view(Some(3)).db,
            FLOOR_DB,
            "轨没了，表应当落回表底，而不是停在旧读数上"
        );
    }
}
