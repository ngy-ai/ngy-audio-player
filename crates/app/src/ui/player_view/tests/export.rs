//! 工程导出入口：空工程不该真的去弹保存框。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
use core::prelude::v1::test;

use super::super::view::PlayerView;
use super::harness::Harness;

#[gpui_kit::test]
fn exporting_an_empty_project_reports_instead_of_opening_a_dialog(cx: &mut TestAppContext) {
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

    let view = slot.borrow().clone().expect("视图没有建出来");
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.render_project_dialog(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        assert!(view.render_job.is_none(), "空工程不该真的开始导出");
        assert!(view.dialog_open.is_none(), "空工程不该弹保存框");
        let (text, _) = view.notice.clone().expect("应当给一条提示");
        assert!(text.contains("还没有片段"), "提示内容：{text}");
    });
}
