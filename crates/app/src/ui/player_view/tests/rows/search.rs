//! 搜索：关键字怎么匹配，过滤后行数与可见队列怎么变。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
// 这一行把 std 的那个拿回来。
use core::prelude::v1::test;

use super::super::super::queue::track_matches;
use super::super::super::view::PlayerView;
use super::super::harness::{Harness, tagged};

#[test]
fn search_matches_title_artist_and_album_ignoring_case() {
    let track = tagged("a.mp3", "Lemon", "米津玄師", "STRAY SHEEP");
    assert!(track_matches(&track, ""), "空关键字应当放行");
    assert!(track_matches(&track, "lemon"), "标题不区分大小写");
    assert!(track_matches(&track, "stray"), "专辑也能命中");
    assert!(track_matches(&track, "米津"), "艺人也能命中");
    assert!(!track_matches(&track, "周杰伦"));
}

#[gpui_kit::test]
fn searching_filters_rows_and_clearing_restores_them(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, _cx| {
                view.playlists[0].tracks = vec![
                    tagged("a.mp3", "晴天", "周杰伦", "叶惠美"),
                    tagged("b.flac", "Lemon", "米津玄師", "STRAY SHEEP"),
                    tagged("c.wav", "夜曲", "周杰伦", "十一月的萧邦"),
                ];
                view.refresh_view();
            });
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("track:2").is_some(), "没过滤时三行都在");
        assert!(
            window.try_find("search-tracks").is_some(),
            "歌单头上应当有常驻的搜索框"
        );
    })
    .unwrap();

    let view = slot.borrow().clone().expect("视图没有建出来");

    // 就地输入：点一下搜索框、敲关键字，不用再点「应用」。
    // 关键字是走 Change 事件回写的，事件在一轮更新结束才派发，所以断言要放到下一轮。
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("search-tracks", cx);
        // 键盘焦点确实落在搜索框里：主界面的快捷键就是靠这一点让开的。
        let focused = view
            .read(cx)
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        assert!(focused, "点搜索框之后键盘焦点应当在输入框里");
        window.input("周杰伦", cx);
    })
    .unwrap();

    let query = cx.update(|app| view.read(app).query.clone());
    assert_eq!(query, "周杰伦", "敲进搜索框的字应当写回关键字");

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("track:0").is_some());
        assert!(
            window.try_find("track:1").is_none(),
            "Lemon 不该留在过滤后的列表里"
        );
        assert!(window.try_find("track:2").is_some());
    })
    .unwrap();

    // 过滤后的可见行就是播放队列，队列里只该剩命中的两首。
    assert_eq!(
        cx.update(|app| view.read(app).visible_tracks().len()),
        2,
        "队列应当只剩命中关键字的曲目"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        for _ in 0..3 {
            window.press("backspace", cx);
        }
    })
    .unwrap();

    let state = cx.update(|app| {
        let view = view.read(app);
        (view.query.clone(), view.visible_tracks().len())
    });
    assert!(state.0.is_empty(), "删掉关键字应当清掉过滤");
    assert_eq!(state.1, 3, "清掉之后三首都要回来");
}
