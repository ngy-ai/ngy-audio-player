//! 录音键：没有音频设备时要解释清楚，并且不在工程里留下空轨。
//!
//! 真机录音链路由 `ngy-daw` 的 `tests/record.rs` 验；这里只验界面这一侧
//! 的失败路径——测试窗口不开音频设备，正好是「没有设备」那种情况。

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
