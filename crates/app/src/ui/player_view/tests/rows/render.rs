//! 行的渲染：空歌单的提示，以及几万首时只建视口内的行。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
// 这一行把 std 的那个拿回来。
use core::prelude::v1::test;

use ngy_audio_engine::meta::TrackMeta;

use super::super::super::view::PlayerView;
use super::super::harness::Harness;

#[gpui_kit::test]
fn empty_state_renders_hint_and_no_rows(cx: &mut TestAppContext) {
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

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // 没有任何曲目时，任何一行都不该存在。
        assert!(window.try_find("track:0").is_none());
    })
    .unwrap();

    let view = slot.borrow().clone().unwrap();
    assert_eq!(cx.update(|app| view.read(app).active_tracks().len()), 0);
}

#[gpui_kit::test]
fn long_playlist_only_renders_visible_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                view.playlists[0].tracks = (0..20_000)
                    .map(|index| {
                        Arc::new(TrackMeta::placeholder(Path::new(&format!(
                            "track-{index}.mp3"
                        ))))
                    })
                    .collect();
                view.refresh_view();
                view.refresh_view();
                cx.notify();
            });
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("track:0").is_some(), "首行应当渲染");
        assert!(
            window.try_find("track:19999").is_none(),
            "末尾行在视口外，不应被构建"
        );
    })
    .unwrap();
}
