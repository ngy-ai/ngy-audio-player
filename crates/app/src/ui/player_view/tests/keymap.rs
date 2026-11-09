//! 快捷键映射的界面回归：改键立即生效、恢复默认、冲突不阻止保存。
//!
//! 用 `simulate_keystrokes` 走真实的键盘入口，验证 `render.rs` 查的是视图里
//! 那张表；纯表逻辑（解析、冲突、JSON）在 `keymap/tests.rs` 里就近测。

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext, Entity, TestAppContext};

use super::super::keymap::KeyMap;
use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::harness::window_with_view;

#[gpui_kit::test]
fn rebinding_a_key_takes_effect_immediately_and_reset_restores_it(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.set_view_mode(ViewMode::Timeline, window, cx)
        });
        window.render_frame(cx);
    })
    .expect("窗口没跑起来");

    let markers = |cx: &mut TestAppContext, view: &Entity<PlayerView>| {
        cx.update(|app| view.read(app).project.markers.len())
    };

    cx.simulate_keystrokes(handle.into(), "m");
    assert_eq!(markers(cx, &view), 1, "默认的 M 打一个标记");

    // 把「播放头打标记」从 m 改到 k，其它动作仍是默认。
    let remapped = KeyMap::from_settings(&[("daw.keymap.add_marker".into(), "k".into())]);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| this.apply_keymap(remapped, cx));
    })
    .expect("窗口没跑起来");

    cx.simulate_keystrokes(handle.into(), "m");
    assert_eq!(markers(cx, &view), 1, "旧键立刻失效，不用重启");
    cx.simulate_keystrokes(handle.into(), "k");
    assert_eq!(markers(cx, &view), 2, "新键立刻生效");

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| this.reset_keymap(cx));
    })
    .expect("窗口没跑起来");
    cx.simulate_keystrokes(handle.into(), "m");
    assert_eq!(markers(cx, &view), 3, "恢复默认后 M 又能打点");
}

#[gpui_kit::test]
fn a_conflicting_binding_is_saved_and_still_reported(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    // 把「下一首」也绑到空格：和「播放 / 暂停」冲突，但不该被拒绝保存。
    let conflicting = KeyMap::from_settings(&[("daw.keymap.next_track".into(), "space".into())]);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.apply_keymap(conflicting, cx);
            assert_eq!(this.keymap.conflicts().len(), 1, "冲突要能查出来");
            assert!(
                this.keymap.lookup("space", false, false, false).is_some(),
                "冲突项照常生效，排在表里的先命中"
            );
            let (text, _) = this.daw_notice.clone().expect("要提示已生效");
            assert!(text.contains("立即生效"), "提示不对：{text}");
        });
    })
    .expect("窗口没跑起来");
}
