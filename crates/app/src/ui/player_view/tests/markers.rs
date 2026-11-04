//! 标记带的界面行为：增删改撤销、快捷键定位、千级标记下仍可点击。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext, Entity, TestAppContext};

use ngy_daw::time::seconds_to_frames;

use super::super::timeline::ViewMode;
use super::super::timeline_markers::MarkerDrag;
use super::super::view::PlayerView;
use super::harness::Harness;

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

#[gpui_kit::test]
fn add_rename_move_and_remove_are_each_one_undo_step(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            let rate = u64::from(this.project.sample_rate);
            this.marker_context_frame = Some(rate);
            let id = this.add_marker_here(cx);
            assert_eq!(this.project.markers.len(), 1);
            assert_eq!(this.project.marker(id).unwrap().position, rate);

            this.undo(window, cx);
            assert!(this.project.markers.is_empty(), "撤销要退回整个打点");
            this.redo(window, cx);
            assert_eq!(this.project.markers.len(), 1, "重做把标记带回来");

            this.rename_marker(id, "副歌", cx);
            assert_eq!(this.project.marker(id).unwrap().name, "副歌");
            this.undo(window, cx);
            assert_eq!(this.project.marker(id).unwrap().name, "", "改名也能撤销");

            this.move_marker(id, rate * 2, cx);
            assert_eq!(this.project.marker(id).unwrap().position, rate * 2);
            this.undo(window, cx);
            assert_eq!(
                this.project.marker(id).unwrap().position,
                rate,
                "移动也能撤销"
            );

            this.remove_marker(id, cx);
            assert!(this.project.markers.is_empty());
            this.undo(window, cx);
            assert_eq!(this.project.markers.len(), 1, "删除也能撤销");
            assert_eq!(this.selected_marker, None, "删掉之后不该还选着它");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn pressing_m_adds_a_marker_at_the_playhead(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.set_view_mode(ViewMode::Timeline, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle.into(), "m");
    let state = cx.update(|app| {
        let this = view.read(app);
        (this.project.markers.len(), this.selected_marker)
    });
    assert_eq!(state.0, 1, "M 应当打一个点");
    assert!(state.1.is_some(), "新标记应当被选中");
}

#[gpui_kit::test]
fn shift_m_opens_a_naming_dialog(cx: &mut TestAppContext) {
    // 弹窗挂在 `Root` 上，普通 Harness 窗口撑不起来，这里换专用夹具。
    cx.update(gpui_kit::init);
    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = super::harness::root_window(cx, slot.clone());
    let view = slot.borrow().clone().expect("视图没有建出来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.set_view_mode(ViewMode::Timeline, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle.into(), "shift-m");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    let state = cx.update(|app| {
        let this = view.read(app);
        (this.project.markers.len(), this.selected_marker)
    });
    assert_eq!(state.0, 1, "Shift+M 也只打一个点");
    assert!(state.1.is_some(), "新标记是命名框的目标");

    // 命名框里打「m」不该被根视图的 M 快捷键截走，否则每敲一个字就多一个标记。
    cx.simulate_keystrokes(handle.into(), "m");
    let count = cx.update(|app| view.read(app).project.markers.len());
    assert_eq!(count, 1, "输入框打字不该再打点");
}

#[gpui_kit::test]
fn clicking_a_marker_lands_on_exactly_that_frame(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let (id, frames) = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.set_view_mode(ViewMode::Timeline, window, cx);
                let rate = u64::from(this.project.sample_rate);
                // 工程得有长度：`daw_seek_to` 对空工程会直接返回。
                let track = this.project.add_track("A");
                this.project
                    .add_clip(track, ngy_daw::Clip::new("a.wav".into(), 0, rate * 10));
                let frames = rate * 2 + 12_345;
                this.marker_context_frame = Some(frames);
                let id = this.add_marker_here(cx);
                (id, frames)
            })
        })
        .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(format!("daw-marker:{id}")).is_some(),
            "标记块应当可点"
        );
        window.click(format!("daw-marker:{id}"), cx);
        window.render_frame(cx);
    })
    .unwrap();

    let state = cx.update(|app| {
        let this = view.read(app);
        (
            this.selected_marker,
            seconds_to_frames(this.daw_position(), this.project.sample_rate),
        )
    });
    assert_eq!(state.0, Some(id), "点标记应当选中它");
    assert_eq!(state.1, frames, "播放头必须正好落在标记的帧上，误差 0");
}

#[gpui_kit::test]
fn double_clicking_the_empty_lane_adds_a_marker(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            cx.notify();
        });
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("daw-marker-lane").is_some(), "标记带要渲染");
        window.double_click("daw-marker-lane", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let count = cx.update(|app| view.read(app).project.markers.len());
    assert_eq!(count, 1, "双击空白处应当打一个点");
}

#[gpui_kit::test]
fn a_thousand_markers_keep_the_lane_interactive(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let (first, last) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let rate = u64::from(this.project.sample_rate);
                let mut ids = Vec::new();
                for index in 0..1_000 {
                    ids.push(
                        this.project
                            .add_marker((index + 1) * rate, format!("M{index}")),
                    );
                }
                // 导出选区是盖在整张画布上的绝对定位层：它不该把标记点吞掉。
                this.export_range = Some((0, rate));
                cx.notify();
                (ids[0], ids[999])
            })
        })
        .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("daw-ruler").is_some(), "标尺还在");
        assert!(
            window.try_find(format!("daw-marker:{first}")).is_some(),
            "视口内的标记要画出来"
        );
        assert!(
            window.try_find(format!("daw-marker:{last}")).is_none(),
            "视口外的标记不该建元素"
        );
        window.click(format!("daw-marker:{first}"), cx);
        window.render_frame(cx);
        // 标尺自己也还收得到点击，一千个标记不该把它盖住。
        window.click("daw-ruler", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let state = cx.update(|app| {
        let this = view.read(app);
        (this.selected_marker, this.project.markers.len())
    });
    assert_eq!(state.1, 1_000, "点标尺不该顺手改标记");
    let selected = state.0;
    assert_eq!(selected, Some(first), "千级标记下点第一个仍然命中");
}

#[gpui_kit::test]
fn dragging_a_marker_does_not_snap_back_to_its_old_position(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let rate = u64::from(this.project.sample_rate);
            // 标记放在 2.5 秒（不是整秒）；拖到 2.8 秒时，自己的旧位置仍在
            // 8 像素的吸附阈值内。不把自己从候选里剔掉就会弹回 2.5 秒。
            this.marker_context_frame = Some(rate * 5 / 2);
            let id = this.add_marker_here(cx);

            let drag = MarkerDrag::new(id);
            drag.grab.set(0.0);
            drag.fine.set(false);
            // 无窗口布局时画布左边缘是 0、横向滚动是 0：窗口 x = 秒 × zoom。
            drag.at.set(Some(2.8 * this.timeline_zoom));
            this.apply_marker_drop(&drag, cx);

            assert_eq!(
                this.project.marker(id).unwrap().position,
                rate * 3,
                "剔除自己之后应当吸到更近的整秒 3s，而不是弹回旧位置"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn marker_segments_become_an_export_range(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            let rate = u64::from(this.project.sample_rate);
            let track = this.project.add_track("A");
            this.project
                .add_clip(track, ngy_daw::Clip::new("a.wav".into(), 0, rate * 10));
            this.project.add_marker(rate * 2, "第一段");
            this.project.add_marker(rate * 6, "第二段");
            assert!(this.select_marker_segment(cx));
            assert_eq!(this.export_range, Some((0, rate * 2)), "播放头在开头");
        });
    })
    .unwrap();
}
