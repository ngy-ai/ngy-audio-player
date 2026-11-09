//! 片段包络的拖点编辑：落点换算、拖出删除、点是否真的画出来。
//!
//! 折线采样与求值的纯函数在 `crates/daw/src/project/model/envelope.rs` 里验；
//! 这里验的是「拖完之后工程与撤销栈变成什么样」，直接驱动落点函数，不依赖
//! 真实鼠标事件（和标记拖动的测法一致）。

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::{Clip, EnvelopePoint};

use super::super::timeline::ViewMode;
use super::super::timeline_envelope::EnvelopeDrag;
use super::harness::window_with_view;

/// 造一条两秒片段，包络两点：0 秒 1.0、1 秒 0.5。
fn setup(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::WindowHandle<super::harness::Harness>,
    gpui_kit::Entity<super::super::view::PlayerView>,
    u64,
    u64,
) {
    let (handle, view) = window_with_view(cx);
    let (clip_id, length) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let rate = u64::from(this.project.sample_rate);
                let track = this.project.add_track("人声");
                let length = rate * 2;
                let clip_id = this
                    .project
                    .add_clip(track, Clip::new("a.wav".into(), 0, length))
                    .expect("轨还在");
                this.project.clip_mut(clip_id).unwrap().envelope = vec![
                    EnvelopePoint::new(0, 1.0),
                    EnvelopePoint::new(length / 2, 0.5),
                ];
                cx.notify();
                (clip_id, length)
            })
        })
        .expect("窗口没跑起来");
    (handle, view, clip_id, length)
}

#[gpui_kit::test]
fn dragging_a_point_changes_both_position_and_gain(cx: &mut TestAppContext) {
    let (handle, view, clip_id, length) = setup(cx);

    let drag = EnvelopeDrag::new(clip_id, 1, 0.0, 8.0, 200.0, 64.0);
    drag.grab.set((5.0, 5.0));
    // 行内 (150, 24) → 片段内点中心 (150, 16)：横向 75%、纵向 25%。
    drag.at.set(Some((150.0, 24.0)));

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| this.apply_envelope_drop(&drag, cx));
    })
    .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        let points = &this.project.clip(clip_id).unwrap().envelope;
        assert_eq!(points.len(), 2, "拖动不该凭空多一个点");
        assert_eq!(points[0].position, 0, "按位置有序，0 秒的点仍在最前");
        assert_eq!(points[1].position, length * 3 / 4, "横向拖到 75%");
        assert!(
            (points[1].value - 1.5).abs() < 1e-3,
            "纵向拖到 25% 该是上限的 75%：{}",
            points[1].value
        );
        assert_eq!(this.undo.len(), 1, "一次拖动只压一步撤销");
        let (text, _) = this.daw_notice.clone().expect("要提示");
        assert!(text.contains("包络点"), "提示不对：{text}");
    });
}

#[gpui_kit::test]
fn dragging_a_point_past_the_clip_edge_removes_it(cx: &mut TestAppContext) {
    let (handle, view, clip_id, _length) = setup(cx);

    let drag = EnvelopeDrag::new(clip_id, 1, 0.0, 8.0, 200.0, 64.0);
    drag.grab.set((5.0, 5.0));
    // 行内 y = 172 → 片段内 y = 164，远超片段高度 64 + 24 的删除余量。
    drag.at.set(Some((150.0, 172.0)));

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| this.apply_envelope_drop(&drag, cx));
    })
    .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert_eq!(this.project.clip(clip_id).unwrap().envelope.len(), 1);
        assert_eq!(this.undo.len(), 1);
        let (text, _) = this.daw_notice.clone().expect("要提示");
        assert!(text.contains("删除包络点"), "提示不对：{text}");
    });
}

#[gpui_kit::test]
fn envelope_points_are_rendered_as_draggable_handles(cx: &mut TestAppContext) {
    let (handle, _view, clip_id, _length) = setup(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("daw-envelope-point:{clip_id}:0"))
                .is_some(),
            "第一个包络点要能点"
        );
        assert!(
            window
                .try_find(format!("daw-envelope-point:{clip_id}:1"))
                .is_some(),
            "第二个包络点要能点"
        );
    })
    .expect("窗口没跑起来");
}
