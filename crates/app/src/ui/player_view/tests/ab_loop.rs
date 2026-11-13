//! A/B 重复：两点怎么记、什么时候算有效区间。
//!
//! 循环本身在解码线程里做，这里只验界面这一层的记账与提示。

use gpui_kit::TestAppContext;
use gpui_kit::*;

use ngy_audio_engine::{PlaybackState, QueueMode, Reading, Snapshot};

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
use core::prelude::v1::test;

use super::super::ab_loop::AbPoint;
use super::super::view::PlayerView;
use super::harness::window_with_view;

fn snapshot(position: f64) -> Snapshot {
    Snapshot {
        state: PlaybackState::Playing,
        position,
        duration: 60.0,
        volume: 1.0,
        backend: None,
        error: None,
        track: None,
        finished_serial: 0,
        device: String::new(),
        queue_index: None,
        mode: QueueMode::default(),
        loudness: Reading::SILENT,
    }
}

/// 把播放位置挪到 `position` 再设一个点，模拟「播到这儿按 Shift+A / Shift+B」。
fn set_at(cx: &mut TestAppContext, view: &Entity<PlayerView>, position: f64, point: AbPoint) {
    view.update(cx, |view, cx| {
        view.snapshot = Some(snapshot(position));
        view.set_ab_point(point, cx);
    });
}

#[gpui_kit::test]
fn nothing_to_mark_before_a_track_is_playing(cx: &mut TestAppContext) {
    let (_handle, view) = window_with_view(cx);
    view.update(cx, |view, cx| view.set_ab_point(AbPoint::A, cx));

    let (start, end, notice) = cx.update(|app| {
        let view = view.read(app);
        (view.ab_start, view.ab_end, view.notice.clone())
    });
    assert_eq!(start, None, "没在播时不该记下 A 点");
    assert_eq!(end, None);
    assert!(notice.is_some(), "要告诉用户先播放一首");
}

#[gpui_kit::test]
fn two_points_make_a_loop_and_b_must_follow_a(cx: &mut TestAppContext) {
    let (_handle, view) = window_with_view(cx);

    set_at(cx, &view, 10.0, AbPoint::A);
    assert_eq!(cx.update(|app| view.read(app).ab_loop_range()), None);

    // B 落在 A 之前：提示并保持原状，不留一个反向区间。
    set_at(cx, &view, 5.0, AbPoint::B);
    let (end, notice) = cx.update(|app| {
        let view = view.read(app);
        (view.ab_end, view.notice.clone())
    });
    assert_eq!(end, None, "B 在 A 前面时不该记下来");
    assert!(
        notice.is_some_and(|(text, _)| text.contains("之后")),
        "提示要说清 B 点要落在 A 点之后"
    );

    set_at(cx, &view, 20.0, AbPoint::B);
    assert_eq!(
        cx.update(|app| view.read(app).ab_loop_range()),
        Some((10.0, 20.0))
    );
}

#[gpui_kit::test]
fn moving_a_past_b_drops_the_stale_point(cx: &mut TestAppContext) {
    let (_handle, view) = window_with_view(cx);
    set_at(cx, &view, 10.0, AbPoint::A);
    set_at(cx, &view, 20.0, AbPoint::B);

    // 把 A 挪到 B 之后：旧的 B 已经没有意义，得让用户重设，而不是循环一个空区间。
    set_at(cx, &view, 30.0, AbPoint::A);
    let (start, end, range) = cx.update(|app| {
        let view = view.read(app);
        (view.ab_start, view.ab_end, view.ab_loop_range())
    });
    assert_eq!(start, Some(30.0));
    assert_eq!(end, None);
    assert_eq!(range, None);

    // 再设一次 B 就重新生效。
    set_at(cx, &view, 40.0, AbPoint::B);
    assert_eq!(
        cx.update(|app| view.read(app).ab_loop_range()),
        Some((30.0, 40.0))
    );
}

#[gpui_kit::test]
fn clearing_forgets_both_points(cx: &mut TestAppContext) {
    let (_handle, view) = window_with_view(cx);
    set_at(cx, &view, 1.0, AbPoint::A);
    set_at(cx, &view, 3.0, AbPoint::B);

    view.update(cx, |view, cx| view.clear_ab_loop(cx));
    let (start, end, range) = cx.update(|app| {
        let view = view.read(app);
        (view.ab_start, view.ab_end, view.ab_loop_range())
    });
    assert_eq!((start, end), (None, None));
    assert_eq!(range, None);
}
