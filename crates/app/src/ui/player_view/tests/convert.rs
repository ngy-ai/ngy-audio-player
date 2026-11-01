//! 格式转换：菜单入口与对话框里的格式选项。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestAppContext;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，这一行把 std 的拿回来。
use core::prelude::v1::test;

use ngy_audio_engine::convert::TargetFormat;

use super::super::view::PlayerView;
use super::harness::{root_window, samples};

#[gpui_kit::test]
fn the_conversion_dialog_offers_every_format(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = root_window(cx, slot.clone());
    let view = slot.borrow().clone().expect("视图没有建出来");

    let samples = samples();
    if samples.is_empty() {
        eprintln!("跳过：没有 testdata 样本");
        return;
    }

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.add_paths(samples, false, window, cx);
            view.open_convert_dialog(window, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);

        // 关闭按钮、开始按钮都在：先确认对话框真的挂上了。
        assert!(
            window.try_find_by_label("关闭").is_some(),
            "确认层应当有「关闭」"
        );
        assert!(
            window.try_find_by_label("开始转换").is_some(),
            "确认层里应当有开始按钮"
        );
        // 目标格式一个不落：清单由 `TargetFormat::ALL` 决定，界面必须全画出来。
        for target in TargetFormat::ALL {
            let label = target.label();
            assert!(
                window.try_find_by_label(label).is_some(),
                "转换格式里应当有 {label}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_file_menu_offers_format_conversion(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = root_window(cx, slot.clone());

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("menu-file", cx);
        window.render_frame(cx);

        assert!(
            window.try_find_by_label("格式转换…").is_some(),
            "文件菜单里应当有格式转换入口"
        );
    })
    .unwrap();
}
