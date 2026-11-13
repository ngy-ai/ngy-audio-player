//! 歌单：各自持曲、歌单栏切换、新建与删除的对话框流程。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestAppContext;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::{Cancel, Confirm};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
// 这一行把 std 的那个拿回来。
use core::prelude::v1::test;

use super::super::view::PlayerView;
use super::harness::{Harness, root_window, samples, window_with_view};

#[gpui_kit::test]
fn playlists_hold_their_own_tracks(cx: &mut TestAppContext) {
    let paths = samples();
    if paths.len() < 3 {
        eprintln!("跳过：缺少 testdata 样本");
        return;
    }

    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        let first_two = paths[..2].to_vec();
        let third = paths[2].clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                view.add_paths(first_two, false, window, cx);
                view.create_playlist("歌单 2".into(), cx);
                view.add_paths(vec![third], false, window, cx);
            });
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    let view = slot.borrow().clone().expect("视图没有建出来");
    let state = cx.update(|app| {
        let view = view.read(app);
        (
            view.playlists.len(),
            view.active,
            view.playlists
                .iter()
                .map(|list| list.tracks.len())
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(state.0, 2, "应当有两张歌单");
    assert_eq!(state.1, 1, "新建之后应当切到新列表");
    assert_eq!(state.2, vec![2, 1], "两个列表各管各的曲目");

    cx.update(|app| view.update(app, |view, cx| view.switch_playlist(0, cx)));
    assert_eq!(cx.update(|app| view.read(app).active_tracks().len()), 2);

    cx.update(|app| view.update(app, |view, cx| view.remove_playlist(0, cx)));
    let left = cx.update(|app| {
        let view = view.read(app);
        (
            view.playlists.len(),
            view.active,
            view.playlists[0].name.clone(),
        )
    });
    assert_eq!(left.0, 1, "至少保留一张歌单");
    assert_eq!(left.1, 0);
    assert_eq!(left.2, "歌单 2", "删掉歌单 1 之后歌单 2 应当还在");
}

#[gpui_kit::test]
fn playlist_bar_switches_and_adds_lists(cx: &mut TestAppContext) {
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
    })
    .unwrap();

    let view = slot.borrow().clone().expect("视图没有建出来");

    // 建列表本身要经过命名对话框（弹框流程见下面的 Root 测试），这里直接造数据。
    cx.update(|app| view.update(app, |view, cx| view.create_playlist("我的精选".into(), cx)));
    assert_eq!(cx.update(|app| view.read(app).playlists.len()), 2);
    assert_eq!(
        cx.update(|app| view.read(app).active),
        1,
        "新建之后应当切到新列表"
    );
    assert_eq!(
        cx.update(|app| view.read(app).playlists[1].name.clone()),
        "我的精选",
        "列表该用用户输入的名字"
    );

    // 点名字区域切换，而不是点整个标签（标签中间现在可能落在铅笔图标上）。
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("playlist-name:0", cx);
    })
    .unwrap();
    assert_eq!(cx.update(|app| view.read(app).active), 0);

    cx.update(|app| view.update(app, |view, cx| view.remove_playlist(0, cx)));
    let left = cx.update(|app| {
        let view = view.read(app);
        (view.playlists.len(), view.playlists[0].name.clone())
    });
    assert_eq!(left.0, 1);
    assert_eq!(left.1, "我的精选", "删掉歌单 1 之后歌单 2 应当还在");
}

#[gpui_kit::test]
fn the_current_track_entry_toggles_the_now_playing_panel(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    assert!(
        !cx.update(|app| view.read(app).now_playing_open),
        "默认先看歌单，正在播放面板是收着的"
    );

    // 左下角那块「现在在听什么」就是面板开关。
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("now-playing-entry", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(
        cx.update(|app| view.read(app).now_playing_open),
        "点当前曲目应当展开正在播放面板"
    );

    // 面板里的「返回歌单」把它收回去。
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("now-playing-back", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(!cx.update(|app| view.read(app).now_playing_open));
}

#[gpui_kit::test]
fn creating_a_playlist_asks_for_a_name(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = root_window(cx, slot.clone());

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    let view = slot.borrow().clone().expect("视图没有建出来");
    assert_eq!(cx.update(|app| view.read(app).playlists.len()), 1);

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("new-playlist", cx);
        window.render_frame(cx);
    })
    .unwrap();

    assert!(
        cx.update_window(handle.into(), |_, window, cx| window.has_active_dialog(cx))
            .unwrap(),
        "新建列表应当先弹命名对话框"
    );
    assert_eq!(
        cx.update(|app| view.read(app).playlists.len()),
        1,
        "没确认之前不该真的建列表"
    );

    // 默认名已经填进输入框；直接确认就应该得到「歌单 2」。
    cx.update_window(handle.into(), |_, window, cx| {
        window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
        window.render_frame(cx);
    })
    .unwrap();

    let names = cx.update(|app| {
        view.read(app)
            .playlists
            .iter()
            .map(|playlist| playlist.name.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        names,
        vec!["歌单 1".to_string(), "歌单 2".to_string()],
        "确认后应当按输入框里的名字新建列表"
    );
}

/// 打开歌单行的右键菜单，用方向键走到「删除歌单」再回车。
///
/// 菜单项没有 id，只能靠方向键；`SelectDown` 在末项之后会绕回第一项，
/// 所以要数准：查看 / 播放 / 下一首播放 / 重命名歌单 / 删除歌单 = 按五次。
fn open_row_menu_and_pick_delete(handle: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("playlist-tab:0", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        for _ in 0..5 {
            window.press("down", cx);
        }
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
}

/// 造两张歌单：第一张带一首曲目（这样菜单里五项都可点），第二张空。
fn two_playlists(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<PlayerView>) {
    cx.update(gpui_kit::init);
    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = root_window(cx, slot.clone()).into();
    let view = slot.borrow().clone().expect("视图没有建出来");
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.playlists[0].tracks = vec![super::harness::tagged("a.mp3", "a", "x", "")];
            view.refresh_view();
            view.create_playlist("第二张".into(), cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view)
}

#[gpui_kit::test]
fn deleting_a_playlist_asks_for_confirmation(cx: &mut TestAppContext) {
    let (handle, view) = two_playlists(cx);
    assert_eq!(cx.update(|app| view.read(app).playlists.len()), 2);

    open_row_menu_and_pick_delete(handle, cx);
    assert!(
        cx.update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap(),
        "删除歌单应当先确认"
    );
    assert_eq!(
        cx.update(|app| view.read(app).playlists.len()),
        2,
        "确认之前列表不能被删掉"
    );

    // 取消：列表原样保留。
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(Cancel), cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(cx.update(|app| view.read(app).playlists.len()), 2);
}

#[gpui_kit::test]
fn confirming_the_delete_drops_that_playlist(cx: &mut TestAppContext) {
    let (handle, view) = two_playlists(cx);

    // 新开一个窗口走完整流程：一次菜单、一次确认，不依赖「取消之后能否再开菜单」。
    open_row_menu_and_pick_delete(handle, cx);
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
        window.render_frame(cx);
    })
    .unwrap();

    let left = cx.update(|app| {
        view.read(app)
            .playlists
            .iter()
            .map(|playlist| playlist.name.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(left, vec!["第二张".to_string()], "只该删掉被点的那一张");
}

#[gpui_kit::test]
fn the_playlist_row_menu_renames(cx: &mut TestAppContext) {
    let (handle, _view) = two_playlists(cx);

    // 改名不再有常驻按钮，入口在歌单右键菜单里：
    // 查看 / 播放 / 下一首播放 / 重命名歌单 —— 按四次方向键停在第四项。
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("playlist-tab:0", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        for _ in 0..4 {
            window.press("down", cx);
        }
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(
        cx.update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap(),
        "右键菜单里的「重命名歌单」应当弹出改名框"
    );
}

/// 右键第 1 张歌单，按 `downs` 次方向键再回车，等于点中菜单里的第 `downs` 项。
fn pick_row_menu_item(handle: AnyWindowHandle, tab: usize, downs: usize, cx: &mut TestAppContext) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("playlist-tab:{tab}"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        for _ in 0..downs {
            window.press("down", cx);
        }
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_row_menu_plays_the_clicked_playlist(cx: &mut TestAppContext) {
    let (handle, view) = two_playlists(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.playlists[1].tracks = vec![
                super::harness::tagged("x.mp3", "x", "x", ""),
                super::harness::tagged("y.mp3", "y", "x", ""),
            ];
        })
    });

    // 第二项是「播放」：切到这张歌单并换掉播放列表。
    pick_row_menu_item(handle, 1, 2, cx);

    let (active, titles, current) = cx.update(|app| {
        let view = view.read(app);
        (
            view.active,
            view.queue
                .iter()
                .map(|track| track.title.clone())
                .collect::<Vec<_>>(),
            view.playing.as_ref().map(|track| track.title.clone()),
        )
    });
    assert_eq!(active, 1, "「播放」应当先切到被点的那张歌单");
    assert_eq!(titles, vec!["x", "y"]);
    assert_eq!(current.as_deref(), Some("x"));
}

#[gpui_kit::test]
fn the_row_menu_queues_the_playlist_next(cx: &mut TestAppContext) {
    let (handle, view) = two_playlists(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.playlists[1].tracks = vec![
                super::harness::tagged("x.mp3", "x", "x", ""),
                super::harness::tagged("y.mp3", "y", "x", ""),
            ];
            // 预先摆好「正在放 a、队列是 a」：插进来的两首应当排在 a 后面，
            // 而不是把队列换掉（那是「播放」的行为）。
            view.queue = view.playlists[0].tracks.clone();
            view.playing = view.queue.first().cloned();
        })
    });

    pick_row_menu_item(handle, 1, 3, cx);

    let (titles, current) = cx.update(|app| {
        let view = view.read(app);
        (
            view.queue
                .iter()
                .map(|track| track.title.clone())
                .collect::<Vec<_>>(),
            view.playing.as_ref().map(|track| track.title.clone()),
        )
    });
    assert_eq!(titles, vec!["a", "x", "y"], "整张歌单插到当前曲目后面");
    assert_eq!(current.as_deref(), Some("a"), "正在响的那首不能被换掉");
}
