//! 自动化模式的界面侧：建曲线、模式切换、子轨道编辑与撤销，不碰音频。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::test::{ClickOptions, TestWindowExt as _};
use gpui_kit::{AppContext, Entity, MouseButton, TestAppContext, point, px};

use ngy_daw::automation::PARAM_GAIN;
use ngy_daw::project::{
    AutomationMode, AutomationPoint, Clip, Curve, EffectKind, EffectParams, MASTER_OWNER,
    ParamTarget,
};

use super::super::mixer::SlotOwner;
use ngy_daw::time::seconds_to_frames;

use super::super::automation::PointDrop;
use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::harness::Harness;

/// 建一个测试窗口，返回窗口句柄和视图实体。
fn window_with_view(
    cx: &mut TestAppContext,
) -> (gpui_kit::WindowHandle<Harness>, Entity<PlayerView>) {
    cx.update(gpui_kit::init);
    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };
    (handle, slot.borrow().clone().expect("视图没有建出来"))
}

/// 一条轨 + 一条增益曲线 + 两个点，后面的编辑用例都从这个状态出发。
fn lane_with_two_points(this: &mut PlayerView) -> (u64, u64) {
    let track = this.project.add_track("A");
    let lane = this
        .project
        .add_automation(ParamTarget::track_param(track, PARAM_GAIN));
    this.project.automation[0].points = vec![
        AutomationPoint::new(0, -6.0),
        AutomationPoint::new(seconds_to_frames(1.0, this.project.sample_rate), -12.0),
    ];
    (track, lane)
}

#[gpui_kit::test]
fn switching_modes_reuses_one_lane_and_undo_goes_back(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            let track = this.project.add_track("A");

            this.set_automation_mode(track, AutomationMode::Touch, cx);
            assert_eq!(this.project.automation.len(), 1, "第一次切模式要建出曲线");
            assert_eq!(
                this.automation_mode(track, PARAM_GAIN),
                AutomationMode::Touch
            );
            assert_eq!(
                this.automation_record_target(track, PARAM_GAIN),
                Some(this.project.automation[0].id),
                "触摸模式要能录"
            );

            this.set_automation_mode(track, AutomationMode::Latch, cx);
            assert_eq!(
                this.automation_record_target(track, PARAM_GAIN),
                Some(this.project.automation[0].id),
                "锁存模式也要能录"
            );

            this.set_automation_mode(track, AutomationMode::Write, cx);
            assert_eq!(this.project.automation.len(), 1, "同一条参数只该有一条曲线");
            assert_eq!(
                this.automation_mode(track, PARAM_GAIN),
                AutomationMode::Write
            );

            this.set_automation_mode(track, AutomationMode::Read, cx);
            assert_eq!(
                this.automation_record_target(track, PARAM_GAIN),
                None,
                "只读模式不该录"
            );

            this.undo(window, cx);
            assert_eq!(
                this.automation_mode(track, PARAM_GAIN),
                AutomationMode::Write,
                "撤销要退回上一个模式"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn folding_keeps_the_selected_point_and_the_scroll_offsets(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let (track, lane) = lane_with_two_points(this);
            this.automation_open.insert(track);
            this.automation_selected = Some((lane, 1));
            this.timeline_scroll.set_offset(point(px(120.0), px(0.0)));
            this.timeline_vscroll.set_offset(point(px(0.0), px(40.0)));
            let x = f32::from(this.timeline_scroll.offset().x);
            let y = f32::from(this.timeline_vscroll.offset().y);
            let rows = this.automation_row_lanes(track).len();

            this.toggle_automation_lane(track, cx);
            assert!(!this.automation_open.contains(&track), "第一次应当折叠");
            this.toggle_automation_lane(track, cx);
            assert!(this.automation_open.contains(&track), "第二次应当展开");

            assert_eq!(this.automation_selected, Some((lane, 1)), "选中不该丢");
            assert_eq!(
                f32::from(this.timeline_scroll.offset().x),
                x,
                "横向滚动不该动"
            );
            assert_eq!(
                f32::from(this.timeline_vscroll.offset().y),
                y,
                "纵向滚动不该动"
            );
            assert_eq!(
                this.automation_row_lanes(track).len(),
                rows,
                "折叠只藏起来，不该删曲线"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_expanded_lane_sits_below_the_clip_row_instead_of_on_top_of_it(cx: &mut TestAppContext) {
    // 自动化轨是片段行的兄弟行，不是盖在上面的覆盖层：两者的命中区不能有交集，
    // 否则拖片段 / 点曲线会互相抢。
    let (handle, view) = window_with_view(cx);
    let (clip, lane) = cx.update(|app| {
        view.update(app, |this, cx| {
            let (track, lane) = lane_with_two_points(this);
            let rate = this.project.sample_rate;
            let clip = this
                .project
                .add_clip(
                    track,
                    Clip::new("tone.wav".into(), 0, seconds_to_frames(0.5, rate)),
                )
                .expect("轨还在");
            this.mode = ViewMode::Timeline;
            this.automation_open.insert(track);
            cx.notify();
            (clip, lane)
        })
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let clip_row = window
            .try_find(format!("daw-clip:{clip}"))
            .expect("片段应当画出来")
            .bounds();
        let lane_row = window
            .try_find(format!("daw-auto-row:{lane}"))
            .expect("曲线行应当画出来")
            .bounds();
        assert!(
            lane_row.origin.y >= clip_row.origin.y + clip_row.size.height,
            "曲线行要整块落在片段行下面：片段 {:?}，曲线 {:?}",
            clip_row,
            lane_row
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn add_move_curve_and_remove_are_each_one_undo_step(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            let (track, lane) = lane_with_two_points(this);
            let count = |this: &PlayerView| this.project.automation[0].points.len();

            this.add_automation_point(track, Some(lane), 300.0, cx);
            assert_eq!(count(this), 3, "双击应当加点");
            this.undo(window, cx);
            assert_eq!(count(this), 2, "一次撤销要退回整个加点");
            this.redo(window, cx);
            assert_eq!(count(this), 3, "重做把点带回来");

            let first = this.project.automation[0].points[0].position;
            this.drop_automation_point(
                PointDrop {
                    lane,
                    index: 0,
                    x: 200.0,
                    y: 20.0,
                    fine: true,
                    alt: false,
                },
                cx,
            );
            assert_ne!(
                this.project.automation[0].points[0].position, first,
                "拖点应当改位置"
            );
            this.undo(window, cx);
            assert_eq!(this.project.automation[0].points[0].position, first);

            // Alt 拖动只改段间过渡，不动位置与值。
            let position_before = this.project.automation[0].points[0].position;
            this.drop_automation_point(
                PointDrop {
                    lane,
                    index: 0,
                    x: 200.0,
                    y: 8.0,
                    fine: false,
                    alt: true,
                },
                cx,
            );
            assert_eq!(
                this.project.automation[0].points[0].curve,
                Curve::Hold,
                "Alt 拖到上半段应当是阶跃"
            );
            assert_eq!(
                this.project.automation[0].points[0].position, position_before,
                "Alt 拖动不该挪点"
            );
            this.undo(window, cx);

            this.set_automation_curve(lane, 0, Curve::Hold, cx);
            assert_eq!(this.project.automation[0].points[0].curve, Curve::Hold);
            this.undo(window, cx);
            assert_eq!(
                this.project.automation[0].points[0].curve,
                Curve::Linear,
                "改曲率也要能撤销"
            );

            // Shift 交给 `snap_frame` 的 fine 分支：吸附关掉，位置就是原始帧。
            let raw = seconds_to_frames(2.01, this.project.sample_rate);
            assert_eq!(
                this.snap_frame(raw, None, true).position,
                raw,
                "Shift 应当关掉吸附"
            );

            this.remove_automation_point(lane, 0, cx);
            assert_eq!(count(this), 2, "删点应当生效");
            this.undo(window, cx);
            assert_eq!(count(this), 3, "删点也要能撤销");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn double_click_on_an_empty_lane_creates_the_curve_and_a_point(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let track = cx.update(|app| {
        view.update(app, |this, cx| {
            let track = this.project.add_track("A");
            this.mode = ViewMode::Timeline;
            this.automation_open.insert(track);
            cx.notify();
            track
        })
    });
    let empty_id = format!("daw-auto-empty:{track}");

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(empty_id.clone()).is_some(),
            "展开后应当有空子轨道"
        );
        window.double_click(empty_id, cx);
        window.render_frame(cx);
    })
    .unwrap();

    let (lanes, points) = cx.update(|app| {
        let this = view.read(app);
        (
            this.project.automation.len(),
            this.project.automation[0].points.len(),
        )
    });
    assert_eq!(lanes, 1, "双击要顺手建出增益曲线");
    assert_eq!(points, 1, "双击只加一个点");
}

#[gpui_kit::test]
fn right_click_on_a_point_removes_exactly_that_point(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let lane = cx.update(|app| {
        view.update(app, |this, cx| {
            let (track, lane) = lane_with_two_points(this);
            this.mode = ViewMode::Timeline;
            this.automation_open.insert(track);
            cx.notify();
            lane
        })
    });
    let row_id = format!("daw-auto-row:{lane}");
    let zoom = cx.update(|app| view.read(app).timeline_zoom);
    // 第二个点在 1 秒处；从子轨道左上角偏移过去右键，命中半径之内即可。
    let at = point(px(zoom), px(30.0));

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(row_id.clone()).is_some(), "曲线行应当可点");
        window.click_with_options(
            row_id,
            ClickOptions::new()
                .with_button(MouseButton::Right)
                .with_offset(at),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    let hit = cx.update(|app| view.read(app).automation_context);
    assert_eq!(hit, Some((lane, 1)), "右键应当命中 1 秒处的点");

    cx.update_window(handle.into(), |_, window, cx| {
        assert!(window.try_find("popup-menu").is_some(), "右键应当弹出菜单");
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let points = cx.update(|app| view.read(app).project.automation[0].points.len());
    assert_eq!(points, 1, "菜单第一项删掉被右键的那个点");
}

#[gpui_kit::test]
fn an_expanded_lane_does_not_swallow_ruler_clicks(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let (track, lane) = cx.update(|app| {
        view.update(app, |this, cx| {
            let (track, lane) = lane_with_two_points(this);
            this.mode = ViewMode::Timeline;
            this.automation_open.insert(track);
            cx.notify();
            (track, lane)
        })
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("daw-ruler").is_some(), "标尺还在");
        assert!(window.try_find(format!("daw-track-head:{track}")).is_some());
        assert!(window.try_find(format!("daw-auto-row:{lane}")).is_some());
        // 子轨道是标尺 / 片段行之外的兄弟行，点标尺不该落到曲线上加点。
        window.click("daw-ruler", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let points = cx.update(|app| view.read(app).project.automation[0].points.len());
    assert_eq!(points, 2, "标尺点击只该移动播放头");
}

#[gpui_kit::test]
fn a_slot_param_gets_its_own_lane_and_title(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let track = this.project.add_track("人声");
            let slot = this
                .project
                .add_effect(track, EffectKind::Compressor)
                .expect("轨还在");
            let owner = SlotOwner::Track(track);

            this.add_slot_automation_lane(owner, slot, "threshold", cx);
            assert_eq!(this.project.automation.len(), 1, "曲线要建出来");
            let lane = &this.project.automation[0];
            assert_eq!(lane.target.slot_id, slot, "曲线指到槽上，不是轨道");
            assert_eq!(lane.target.param_id, "threshold");
            assert_eq!(lane.points.len(), 1, "空曲线看不见，先落一个点");
            assert_eq!(
                lane.points[0].value,
                EffectParams::default().threshold_db,
                "新点取参数的中立值"
            );
            assert!(this.automation_open.contains(&track), "建完要展开子轨道");
            assert_eq!(this.automation_row_lanes(track), vec![Some(lane.id)]);
            assert_eq!(
                this.automation_lane_title(&this.project.automation[0]),
                "压缩 · 阈值",
                "槽级曲线要标出效果类型"
            );

            // 再点一次只展开，不重复建。
            this.add_slot_automation_lane(owner, slot, "threshold", cx);
            assert_eq!(this.project.automation.len(), 1);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_slot_lane_mode_cycles_and_only_touch_or_write_records(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let track = this.project.add_track("人声");
            let slot = this
                .project
                .add_effect(track, EffectKind::Compressor)
                .expect("轨还在");
            this.add_slot_automation_lane(SlotOwner::Track(track), slot, "threshold", cx);
            let lane = this.project.automation[0].id;
            assert_eq!(this.project.automation[0].mode, AutomationMode::Read);
            assert_eq!(
                this.automation_record_target_slot(track, slot, "threshold"),
                None,
                "只读模式不该录"
            );
            // 同一条轨上的别的槽、或者同名参数挂在别的槽上，都不该被当成这条曲线。
            assert_eq!(
                this.automation_record_target_slot(track, slot + 1, "threshold"),
                None
            );

            this.cycle_automation_lane_mode(lane, cx);
            assert_eq!(this.project.automation[0].mode, AutomationMode::Touch);
            assert_eq!(
                this.automation_record_target_slot(track, slot, "threshold"),
                Some(lane),
                "触摸模式要录"
            );

            // 关 → 只读 → 触摸 → 锁存 → 写入 → 关。
            this.cycle_automation_lane_mode(lane, cx);
            assert_eq!(this.project.automation[0].mode, AutomationMode::Latch);
            assert_eq!(
                this.automation_record_target_slot(track, slot, "threshold"),
                Some(lane),
                "锁存模式也要能录"
            );

            this.cycle_automation_lane_mode(lane, cx);
            assert_eq!(this.project.automation[0].mode, AutomationMode::Write);
            this.cycle_automation_lane_mode(lane, cx);
            assert_eq!(this.project.automation[0].mode, AutomationMode::Off);
            assert_eq!(
                this.automation_record_target_slot(track, slot, "threshold"),
                None
            );

            // 每次切换都能撤销。
            assert!(this.undo.pop().is_some(), "切模式也要压一步撤销");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn master_lanes_use_the_master_owner(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            // 主推子：右键菜单走 `set_automation_mode`，顺手建出曲线并展开。
            this.set_automation_mode(MASTER_OWNER, AutomationMode::Touch, cx);
            assert_eq!(this.project.automation.len(), 1);
            let lane = &this.project.automation[0];
            assert_eq!(lane.target.owner_id, MASTER_OWNER, "主总线用哨兵 owner");
            assert_eq!(lane.target.slot_id, 0);
            assert_eq!(lane.target.param_id, PARAM_GAIN);
            assert!(
                this.automation_open.contains(&MASTER_OWNER),
                "建完要摊开子轨道"
            );
            assert!(this.automation_lane_title(lane).starts_with("主总线 · "));
            assert_eq!(
                this.missing_automation_param(MASTER_OWNER),
                None,
                "主总线没有声像，「+」不该冒出来"
            );

            // 主链上的效果参数：与轨道上的槽走同一套。
            let slot = this.project.add_master_effect(EffectKind::Compressor);
            this.add_slot_automation_lane(SlotOwner::Master, slot, "threshold", cx);
            let lane = this
                .project
                .automation
                .iter()
                .find(|lane| lane.target.slot_id == slot)
                .expect("主链槽的曲线要建出来");
            assert_eq!(lane.target.owner_id, MASTER_OWNER);
            assert_eq!(lane.points.len(), 1, "空曲线看不见，先落一个点");
            assert!(
                this.automation_lane_title(lane)
                    .starts_with("主总线 · 压缩")
            );
            assert_eq!(
                this.automation_record_target_slot(MASTER_OWNER, slot, "threshold"),
                None,
                "默认只读，不录"
            );
        });
    })
    .unwrap();
}

/// 主总线的曲线行排在所有轨道之后：左列只插曲线行，没有轨道行。
#[gpui_kit::test]
fn master_automation_gets_a_row_after_all_tracks(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let lane = cx.update(|app| {
        view.update(app, |this, cx| {
            let track = this.project.add_track("人声");
            this.add_automation_lane(track, PARAM_GAIN, cx);
            this.set_automation_mode(MASTER_OWNER, AutomationMode::Read, cx);
            this.mode = ViewMode::Timeline;
            this.automation_open.insert(MASTER_OWNER);
            cx.notify();
            this.project
                .automation
                .iter()
                .find(|lane| lane.target.owner_id == MASTER_OWNER)
                .expect("主总线曲线已经建出来")
                .id
        })
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(format!("daw-auto-row:{lane}")).is_some(),
            "右列要画出主总线的曲线行"
        );
        assert!(
            window
                .try_find(format!("daw-auto-fold:{MASTER_OWNER}"))
                .is_some(),
            "左列要插同高的行头，否则从这一行起两列错位"
        );
        assert!(
            window
                .try_find(format!("daw-track-head:{MASTER_OWNER}"))
                .is_none(),
            "主总线没有轨道行，只有曲线行"
        );
    })
    .unwrap();
}
