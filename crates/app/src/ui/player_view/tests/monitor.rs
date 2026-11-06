//! 监听开关：输入只有一路，所以是「谁在监听」——打开一条就把其余关掉；
//! 总线没有输入，不该能打开。

use gpui_kit::{AppContext, TestAppContext};

use super::super::timeline::ViewMode;
use super::harness::window_with_view;

#[gpui_kit::test]
fn only_one_track_can_monitor_at_a_time(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let (first, second, bus) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let first = this.project.add_track("人声");
                let second = this.project.add_track("吉他");
                let bus = this.project.add_bus("总线");

                this.toggle_track_monitor(first, cx);
                assert!(monitored(&this.project, first), "第一条应当打开");
                this.toggle_track_monitor(second, cx);
                (first, second, bus)
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(!monitored(&this.project, first), "开第二条时第一条要关掉");
        assert!(monitored(&this.project, second));
        let notice = this.daw_notice.clone().expect("要提示");
        assert!(notice.0.contains("监听：开"), "提示不对：{}", notice.0);
        assert!(notice.0.contains("延迟"), "软件监听要如实标注延迟");
        let _ = bus;
    });
}

#[gpui_kit::test]
fn a_bus_refuses_to_monitor_and_toggles_back_off(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let (track, bus) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                let bus = this.project.add_bus("总线");
                this.toggle_track_monitor(bus, cx);
                assert!(
                    this.daw_notice
                        .as_ref()
                        .is_some_and(|(text, _)| text.contains("总线没有输入")),
                    "总线不该能监听"
                );
                this.toggle_track_monitor(track, cx);
                this.toggle_track_monitor(track, cx);
                (track, bus)
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(!monitored(&this.project, track), "再点一下要关掉");
        assert!(!monitored(&this.project, bus));
    });
}

fn monitored(project: &ngy_daw::project::Project, track: u64) -> bool {
    project.track(track).is_some_and(|track| track.monitor)
}

#[gpui_kit::test]
fn monitor_gain_refuses_to_go_above_zero(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let track = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                this.toggle_track_monitor(track, cx);
                this.set_track_monitor_db(track, 6.0, cx);
                track
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        let gain = this.project.track(track).expect("轨还在").monitor_db;
        assert!((gain - -6.0).abs() < 1e-3, "+6 dB 不该被写进去：{gain}");
        let notice = this.daw_notice.clone().expect("要提示");
        assert!(notice.0.contains("上限"), "应当说明上限：{}", notice.0);
    });
}

#[gpui_kit::test]
fn pulling_monitor_gain_down_to_the_floor_reports_a_mute(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let track = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                this.toggle_track_monitor(track, cx);
                this.set_track_monitor_db(track, -60.0, cx);
                track
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        let gain = this.project.track(track).expect("轨还在").monitor_db;
        assert!((gain - -60.0).abs() < 1e-3, "下限要能设进去：{gain}");
        let notice = this.daw_notice.clone().expect("要提示");
        assert!(
            notice.0.contains("静音"),
            "拉到下限要说清楚是静音：{}",
            notice.0
        );
        assert!(monitored(&this.project, track), "静音不该顺手关掉监听开关");
    });
}
