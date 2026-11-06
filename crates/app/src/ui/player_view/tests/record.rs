//! 录音键：没有音频设备时要解释清楚，并且不在工程里留下空轨。
//!
//! 真机录音链路由 `ngy-daw` 的 `tests/record.rs` 验；这里只验界面这一侧
//! 的失败路径与校准值——测试窗口不开音频设备，正好是「没有设备」那种情况。

use gpui_kit::{AppContext, TestAppContext};

use super::super::timeline::ViewMode;
use super::harness::window_with_view;

#[gpui_kit::test]
fn recording_without_a_device_explains_itself(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            assert!(this.daw.is_none(), "测试窗口里不该开音频设备");
            this.toggle_recording(window, cx);
        })
    })
    .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(this.record_track.is_none(), "没开成录音就不该记着一条轨");
        assert!(this.project.tracks.is_empty(), "没开成录音不该留下空轨");
        let (text, _) = this.daw_notice.clone().expect("要给出提示");
        assert!(text.contains("没有可用的音频设备"), "提示不对：{text}");
    });
}

#[gpui_kit::test]
fn arming_a_track_routes_the_next_take_into_it(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let (armed, other) = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let first = this.project.add_track("人声");
                let second = this.project.add_track("吉他");

                this.toggle_record_arm(first, cx);
                assert_eq!(this.record_armed, Some(first), "点 R 就预备这条");
                assert!(
                    this.daw_notice
                        .as_ref()
                        .is_some_and(|(text, _)| text.contains("录音预备")),
                    "要说明现在预备的是哪条"
                );

                // 输入只有一路，换一条就顶掉上一条。
                this.toggle_record_arm(second, cx);
                assert_eq!(this.record_armed, Some(second));

                // 没有设备时录音失败，但预备轨必须原样留着，不能被当成「新建的轨」删掉。
                this.toggle_recording(window, cx);
                assert!(this.record_track.is_none(), "没设备录不起来");
                assert!(this.project.track(first).is_some());
                assert!(this.project.track(second).is_some());
                assert_eq!(this.project.tracks.len(), 2, "失败不该删掉用户已有的轨");

                this.toggle_record_arm(second, cx);
                assert_eq!(this.record_armed, None, "再点一次就取消预备");
                (first, second)
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(this.project.track(armed).is_some() && this.project.track(other).is_some());
    });
}

#[gpui_kit::test]
fn record_latency_calibration_is_stored_and_bounded(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.set_record_latency_ms(12.5, cx);
            assert!(
                (this.project.record_latency_ms - 12.5).abs() < 1e-3,
                "合法值要写进工程"
            );
            assert!(
                this.daw_notice
                    .as_ref()
                    .is_some_and(|(text, _)| text.contains("前移")),
                "要说明这个值会影响片段起点"
            );

            // 越界只提示，不改工程：悄悄钳到边界会让人以为校准好了。
            this.set_record_latency_ms(800.0, cx);
            assert!((this.project.record_latency_ms - 12.5).abs() < 1e-3);
            assert!(
                this.daw_notice
                    .as_ref()
                    .is_some_and(|(text, _)| text.contains("范围")),
                "越界要报范围"
            );
        })
    })
    .expect("窗口没跑起来");
}
