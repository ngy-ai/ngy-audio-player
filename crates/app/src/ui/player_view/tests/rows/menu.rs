//! 行的右键菜单：移除、删除文件、归类到别的歌单。

use std::cell::RefCell;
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
use super::super::harness::{Harness, samples, tagged};

#[gpui_kit::test]
fn row_context_menu_removes_the_clicked_track(cx: &mut TestAppContext) {
    let paths = samples();
    if paths.len() < 3 {
        eprintln!("跳过：缺少 testdata 样本");
        return;
    }

    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                view.add_paths(paths.clone(), false, window, cx)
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
    let names = |app: &mut gpui_kit::App| -> Vec<String> {
        view.read(app)
            .active_tracks()
            .iter()
            .filter_map(|track| {
                track
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .collect()
    };
    let before = cx.update(|app| names(app));
    let current_before = cx.update(|app| view.read(app).current_index());

    // 右键第三行：菜单弹出来，但不会顺带切歌——菜单项要再点一次才生效。
    cx.update_window(handle.into(), |_, window, cx| {
        window.right_click("track:2", cx);
    })
    .unwrap();
    assert!(
        cx.update_window(handle.into(), |_, window, _| {
            window.try_find("popup-menu").is_some()
        })
        .unwrap(),
        "右键一行应当弹出上下文菜单"
    );
    assert_eq!(
        cx.update(|app| view.read(app).current_index()),
        current_before,
        "右键不该切歌"
    );

    // 菜单里第一项是「从列表移除」，键盘确认后只少这一行。
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(
        cx.update(|app| names(app)),
        vec![before[0].clone(), before[1].clone()]
    );
}

#[gpui_kit::test]
fn deleting_a_track_file_clears_it_from_every_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    // 真文件：这里删的是磁盘上的东西，假的路径测不出来。
    let dir = std::env::temp_dir().join(format!("ngy-app-delete-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("gone.mp3");
    std::fs::write(&path, b"stub").unwrap();

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let _window = {
        let slot = slot.clone();
        let path = path.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                let track = Arc::new(TrackMeta::placeholder(&path));
                view.playlists[0].tracks = vec![track.clone()];
                view.refresh_view();
                view.create_playlist("另一张".into(), cx);
                view.playlists[1].tracks = vec![track];
                view.refresh_view();
                view.switch_playlist(0, cx);
            });
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    let view = slot.borrow().clone().expect("视图没有建出来");
    let track = cx.update(|app| view.read(app).playlists[0].tracks[0].clone());
    cx.update(|app| view.update(app, |view, cx| view.delete_track_file(&track, cx)));

    assert!(!path.exists(), "磁盘上的文件应当被删掉");
    let counts = cx.update(|app| {
        view.read(app)
            .playlists
            .iter()
            .map(|list| list.tracks.len())
            .collect::<Vec<_>>()
    });
    assert_eq!(counts, vec![0, 0], "文件没了，两份列表里都不该再留着这一行");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn tracks_can_be_added_to_and_moved_between_playlists(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let _window = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                view.playlists[0].tracks = vec![
                    tagged("a.mp3", "晴天", "周杰伦", ""),
                    tagged("b.mp3", "Lemon", "米津玄師", ""),
                ];
                view.refresh_view();
                view.create_playlist("第二张".into(), cx);
                view.switch_playlist(0, cx);
            });
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    let view = slot.borrow().clone().expect("视图没有建出来");
    let titles = |app: &mut gpui_kit::App, index: usize| -> Vec<String> {
        view.read(app).playlists[index]
            .tracks
            .iter()
            .map(|track| track.title.clone())
            .collect()
    };
    let second = cx.update(|app| view.read(app).playlists[1].id);

    // 添加到列表：复制一份，当前列表不动。
    cx.update(|app| view.update(app, |view, cx| view.add_track_to_playlist(0, second, cx)));
    assert_eq!(cx.update(|app| titles(app, 0)), vec!["晴天", "Lemon"]);
    assert_eq!(cx.update(|app| titles(app, 1)), vec!["晴天"]);

    // 同一首再加一次不该变成两行。
    cx.update(|app| view.update(app, |view, cx| view.add_track_to_playlist(0, second, cx)));
    assert_eq!(
        cx.update(|app| titles(app, 1)),
        vec!["晴天"],
        "目标列表已有的曲目应当被挡住"
    );

    // 移动：目标列表本来就有这首，只从当前列表删掉，不再加一遍。
    cx.update(|app| view.update(app, |view, cx| view.move_track_to_playlist(0, second, cx)));
    assert_eq!(cx.update(|app| titles(app, 0)), vec!["Lemon"]);
    assert_eq!(cx.update(|app| titles(app, 1)), vec!["晴天"]);

    // 目标列表没有的曲目：两边内容一起变。
    cx.update(|app| view.update(app, |view, cx| view.move_track_to_playlist(0, second, cx)));
    assert!(cx.update(|app| titles(app, 0)).is_empty());
    assert_eq!(cx.update(|app| titles(app, 1)), vec!["晴天", "Lemon"]);
}

#[gpui_kit::test]
fn row_menu_moves_a_track_into_another_list(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                view.playlists[0].tracks = vec![
                    tagged("a.mp3", "晴天", "周杰伦", ""),
                    tagged("b.mp3", "Lemon", "米津玄師", ""),
                ];
                view.refresh_view();
                view.create_playlist("第二张".into(), cx);
                view.switch_playlist(0, cx);
            });
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };
    let view = slot.borrow().clone().expect("视图没有建出来");

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("track:0", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // 菜单第五项是「添加到列表」（前面还有从列表移除 / 定位文件 / 复制文件位置 /
    // 从本地删除）：向右展开，子菜单里就是另一个列表。
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("right", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("submenu").is_some(),
            "「添加到列表」应当展开子菜单"
        );
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let counts = cx.update(|app| {
        view.read(app)
            .playlists
            .iter()
            .map(|list| list.tracks.len())
            .collect::<Vec<_>>()
    });
    assert_eq!(counts, vec![2, 1], "添加只复制，当前列表不该少一行");
}

#[gpui_kit::test]
fn row_menu_copies_the_track_path(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, _cx| {
                view.playlists[0].tracks =
                    vec![tagged("D:/ngytest/audio/copy.mp3", "晴天", "周杰伦", "")];
                view.refresh_view();
            });
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };
    let view = slot.borrow().clone().expect("视图没有建出来");
    let expected = cx.update(|app| view.read(app).active_tracks()[0].path.display().to_string());

    // 右键第三项是「复制文件位置」（前面是从歌单移除 / 定位文件）。
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("track:0", cx);
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let notice = cx.update(|app| view.read(app).notice.clone().map(|(text, _)| text));
    assert_eq!(
        notice.as_deref(),
        Some(format!("已复制文件位置：{expected}").as_str()),
        "菜单项应当真的触发复制动作"
    );
    let copied = cx.update(|app| app.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(
        copied.as_deref(),
        Some(expected.as_str()),
        "剪贴板里应当是这首歌的完整路径"
    );
}
