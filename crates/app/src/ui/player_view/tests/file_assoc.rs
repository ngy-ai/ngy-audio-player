//! 默认播放器确认层：系统里是哪种状态都得给用户一个「关掉、什么也不做」的出口。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestAppContext;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
// 这一行把 std 的那个拿回来。
use core::prelude::v1::test;

use crate::shell;

use super::super::view::PlayerView;
use super::harness::root_window;

#[gpui_kit::test]
fn every_state_of_the_default_player_dialog_has_a_close_button(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = root_window(cx, slot.clone());
    let view = slot.borrow().clone().expect("视图没有建出来");

    // 三态共用同一个确认层，只是文案与按钮不同；关闭按钮不能只在其中一种状态里出现。
    for status in [
        shell::Status::Absent,
        shell::Status::Registered {
            defaults: 3,
            total: 65,
        },
    ] {
        cx.update(|app| view.update(app, |view, _| view.shell_status = status));
        cx.update_window(handle.into(), |_, window, cx| {
            view.update(cx, |view, cx| view.open_default_dialog(window, cx));
            // 一帧挂载对话框，一帧画到位，之后才能查到无障碍节点。
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(
                window.try_find_by_label("Close").is_some(),
                "默认播放器确认层应当有右上角关闭按钮（状态：{status:?}）"
            );
            // 这条快捷方式在正文实体里；能找到它，说明正文确实挂进了对话框。
            assert!(
                window.try_find_by_label("直接设为默认").is_some(),
                "确认层里应当有「直接设为默认」"
            );
            if matches!(status, shell::Status::Registered { .. }) {
                // 这两个动作会改系统状态，所以只能留在 footer，不能挂在 Cancel 上。
                assert!(
                    window.try_find_by_label("取消登记").is_some(),
                    "已登记状态应当还能取消登记"
                );
                assert!(
                    window.try_find_by_label("去系统设置").is_some(),
                    "已登记状态应当还能跳到系统设置"
                );
            }
            // 只验证按钮在不在，绕开 Cancel 回调直接关窗，别在这里碰系统关联。
            window.close_dialog(cx);
            window.render_frame(cx);
        })
        .unwrap();
    }
}
