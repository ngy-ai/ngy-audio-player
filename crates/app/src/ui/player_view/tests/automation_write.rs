//! 自动化写入的界面侧：合批、单步撤销、区间覆盖。
//!
//! 真机路径是「混音线程录点 → 界面每拍取一次 → 并进工程」，这里把最后一步
//! 单独喂进去测：不碰音频设备，也不依赖 `testdata/`。

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN};
use ngy_daw::engine::WritePoint;
use ngy_daw::project::{AutomationMode, AutomationPoint, ParamTarget};
use ngy_daw::time::seconds_to_frames;

use super::super::automation_write::WriteKind;
use super::super::view::PlayerView;
use super::harness::window_with_view;

/// 一条「写入」模式的增益曲线：0 s 与 6 s 各一个 -30 dB 的点。
fn write_lane(this: &mut PlayerView) -> u64 {
    let rate = this.project.sample_rate;
    let track = this.project.add_track("A");
    let lane = this
        .project
        .add_automation(ParamTarget::track_param(track, PARAM_GAIN));
    this.project.automation[0].mode = AutomationMode::Write;
    this.project.automation[0].points = vec![
        AutomationPoint::new(0, -30.0),
        AutomationPoint::new(seconds_to_frames(6.0, rate), -30.0),
    ];
    lane
}

fn recorded(lane: u64, rate: u32, seconds: f64, value: f32) -> WritePoint {
    WritePoint {
        lane,
        position: seconds_to_frames(seconds, rate),
        value,
    }
}

#[gpui_kit::test]
fn a_whole_take_lands_as_one_undo_step(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            let rate = this.project.sample_rate;
            let lane = write_lane(this);
            let before = this.project.automation[0].points.clone();
            let undo_before = this.undo.len();

            this.begin_automation_write(lane);
            // 每拍取一批，模拟录制过程中被取走三次。
            for step in 0..3 {
                let seconds = 1.0 + step as f64;
                this.merge_write_points(
                    vec![recorded(lane, rate, seconds, -12.0 - step as f32)],
                    cx,
                );
            }
            assert_eq!(
                this.project.automation[0].points.len(),
                5,
                "三段录到的点都该并进去"
            );
            assert_eq!(
                this.undo.len(),
                undo_before + 1,
                "整趟录制只压一步撤销，不能一批一步"
            );

            this.finish_automation_write(cx);
            this.undo(window, cx);
            assert_eq!(
                this.project.automation[0].points, before,
                "一次撤销要退回整段录制之前"
            );
            this.redo(window, cx);
            assert_eq!(
                this.project.automation[0].points.len(),
                5,
                "重做把录到的点带回来"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn writing_over_a_range_keeps_the_curve_outside_it(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let rate = this.project.sample_rate;
            let lane = write_lane(this);
            // 中间再补两个点，写模式要盖掉的正是这一段。
            this.project.automation[0].points = vec![
                AutomationPoint::new(0, -30.0),
                AutomationPoint::new(seconds_to_frames(2.0, rate), -20.0),
                AutomationPoint::new(seconds_to_frames(4.0, rate), -10.0),
                AutomationPoint::new(seconds_to_frames(6.0, rate), -30.0),
            ];

            this.begin_automation_write(lane);
            this.merge_write_points(
                vec![
                    recorded(lane, rate, 2.0, -6.0),
                    recorded(lane, rate, 3.0, -3.0),
                    recorded(lane, rate, 4.0, -1.0),
                ],
                cx,
            );

            let points = this.project.automation[0].points.clone();
            assert_eq!(
                points
                    .iter()
                    .map(|point| point.position)
                    .collect::<Vec<_>>(),
                vec![
                    0,
                    seconds_to_frames(2.0, rate),
                    seconds_to_frames(3.0, rate),
                    seconds_to_frames(4.0, rate),
                    seconds_to_frames(6.0, rate),
                ],
                "区间 2–4 s 里的旧点被替换，区间外的不动：{points:?}"
            );
            assert_eq!(
                (points[0].value, points[4].value),
                (-30.0, -30.0),
                "覆盖区间之前 / 之后的点一个都不该改"
            );
            assert_eq!(
                (points[1].value, points[2].value, points[3].value),
                (-6.0, -3.0, -1.0),
                "区间内要按录到的值走"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn write_mode_records_every_write_lane_in_one_take(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let rate = this.project.sample_rate;
            let gain = write_lane(this);
            let track = this.project.tracks[0].id;
            let pan = this
                .project
                .add_automation(ParamTarget::track_param(track, PARAM_PAN));
            this.project.automation[1].mode = AutomationMode::Write;
            // 第三条是只读：不该被拉进这一趟。
            let other = this.project.add_track("B");
            let quiet = this
                .project
                .add_automation(ParamTarget::track_param(other, PARAM_GAIN));
            this.project.automation[2].mode = AutomationMode::Read;

            this.begin_automatic_write();
            let session = this.automation_write.as_ref().expect("写模式要起录");
            assert_eq!(session.kind, WriteKind::Automatic);
            assert_eq!(session.lanes, vec![gain, pan], "只拉写曲线，只读的不碰");
            assert!(!session.lanes.contains(&quiet), "只读曲线不该进这一趟");

            // 两条曲线的点在同一批里并进工程，只压一步撤销。
            let undo_before = this.undo.len();
            this.merge_write_points(
                vec![
                    recorded(gain, rate, 1.0, -10.0),
                    recorded(pan, rate, 1.0, 0.4),
                ],
                cx,
            );
            assert_eq!(this.undo.len(), undo_before + 1, "一趟只压一步撤销");
            assert_eq!(
                this.project.automation[0].points.len(),
                3,
                "增益曲线：原有两点 + 录到一点"
            );
            assert_eq!(
                this.project.automation[1].points.len(),
                1,
                "声像曲线也录到了"
            );
            assert!(
                this.project.automation[2].points.is_empty(),
                "只读曲线不该被写"
            );

            // 会话已经在录，再叫一次不该重开。
            this.begin_automatic_write();
            assert_eq!(
                this.automation_write
                    .as_ref()
                    .map(|session| session.lanes.len()),
                Some(2),
                "同一趟会话里不该重复起录"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn latch_keeps_recording_after_the_fader_is_released(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let rate = this.project.sample_rate;
            let lane = write_lane(this);
            let track = this.project.tracks[0].id;
            this.project.automation[0].mode = AutomationMode::Latch;

            this.begin_automation_write(lane);
            assert_eq!(
                this.automation_write.as_ref().map(|session| session.kind),
                Some(WriteKind::Latch),
                "锁存模式起笔的会话要按锁存收笔"
            );

            this.merge_write_points(vec![recorded(lane, rate, 1.0, -12.0)], cx);
            this.end_manual_write(cx);
            assert!(
                this.automation_write
                    .as_ref()
                    .is_some_and(|session| session.armed),
                "锁存松手之后仍在录"
            );
            assert!(
                this.daw_notice
                    .as_ref()
                    .is_some_and(|(text, _)| text.contains("锁存")),
                "松手时要明确说清还在录"
            );

            // 再录一段仍是同一个会话：一次锁存录制只压一步撤销。
            let undo_before = this.undo.len();
            this.merge_write_points(vec![recorded(lane, rate, 3.0, -20.0)], cx);
            assert_eq!(this.undo.len(), undo_before, "同一次锁存录制不重复压撤销");
            assert_eq!(
                this.project.automation[0].points.len(),
                4,
                "松手之后录到的点照样并进曲线"
            );

            // 切回只读：立刻发收笔命令。
            this.set_automation_mode(track, AutomationMode::Read, cx);
            assert!(
                this.automation_write
                    .as_ref()
                    .is_some_and(|session| !session.armed),
                "切走模式要立刻收笔"
            );
        });
    })
    .unwrap();
}
