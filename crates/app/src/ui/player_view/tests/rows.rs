//! 列表行：空状态、拖动换序、右键删除、搜索过滤。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
// 这一行把 std 的那个拿回来。
use core::prelude::v1::test;

use ngy_audio_engine::meta::TrackMeta;

use super::super::queue::{SortKey, track_matches};
use super::super::view::PlayerView;
use super::harness::{Harness, samples, tagged, window_with_view};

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

#[gpui_kit::test]
fn tracks_can_be_reordered_and_removed(cx: &mut TestAppContext) {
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
    let order = |app: &mut gpui_kit::App| -> Vec<PathBuf> {
        view.read(app)
            .active_tracks()
            .iter()
            .map(|track| track.path.clone())
            .collect()
    };
    let before = cx.update(|app| order(app));

    cx.update(|app| view.update(app, |view, cx| view.move_track_to(0, 1, cx)));
    let after = cx.update(|app| order(app));
    assert_eq!(after[0], before[1], "下移之后第二首应当排到第一行");
    assert_eq!(after[1], before[0]);
    assert_eq!(after[2], before[2]);

    cx.update(|app| view.update(app, |view, cx| view.remove_track(1, cx)));
    let left = cx.update(|app| order(app));
    assert_eq!(left, vec![before[1].clone(), before[2].clone()]);
}

#[gpui_kit::test]
fn dropping_a_track_lands_at_the_drop_index(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let _window = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    let view = slot.borrow().clone().expect("视图没有建出来");
    // 用占位曲目就够：排序只看路径 / 标题，不读文件。
    let titles = cx.update(|app| {
        view.update(app, |view, cx| {
            view.playlists[0].tracks = ["a", "b", "c", "d"]
                .iter()
                .map(|name| Arc::new(TrackMeta::placeholder(Path::new(&format!("{name}.mp3")))))
                .collect();
            cx.notify();
            view.playlists[0]
                .tracks
                .iter()
                .map(|track| track.title.clone())
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(titles, vec!["a", "b", "c", "d"]);

    // 往下拖：c 落到第一行，其余保持相对顺序。
    cx.update(|app| view.update(app, |view, cx| view.move_track_to(2, 0, cx)));
    let titles = cx.update(|app| {
        view.read(app).playlists[0]
            .tracks
            .iter()
            .map(|track| track.title.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(titles, vec!["c", "a", "b", "d"]);

    // 往上拖：再把 c 放到末尾。
    cx.update(|app| view.update(app, |view, cx| view.move_track_to(0, 3, cx)));
    let titles = cx.update(|app| {
        view.read(app).playlists[0]
            .tracks
            .iter()
            .map(|track| track.title.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(titles, vec!["a", "b", "d", "c"]);

    // 越界的落点不动列表。
    cx.update(|app| view.update(app, |view, cx| view.move_track_to(0, 99, cx)));
    let titles = cx.update(|app| {
        view.read(app).playlists[0]
            .tracks
            .iter()
            .map(|track| track.title.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(titles, vec!["a", "b", "d", "c"]);
}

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

    // 菜单第四项是「添加到列表」（前面还有从列表移除 / 定位文件 / 从本地删除）：
    // 向右展开，子菜单里就是另一个列表。
    cx.update_window(handle.into(), |_, window, cx| {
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
    })
    .unwrap();

    let view = slot.borrow().clone().expect("视图没有建出来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.query = "周杰伦".into();
            view.refresh_view();
            cx.notify();
        });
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
        window.click("search-clear", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let state = cx.update(|app| {
        let view = view.read(app);
        (view.query.clone(), view.visible_tracks().len())
    });
    assert!(state.0.is_empty(), "点标记应当清掉关键字");
    assert_eq!(state.1, 3, "清掉之后三首都要回来");
}

/// 手工时间戳的曲目：排序只看元数据，不依赖真实文件的 mtime。
fn stamped(path: &str, seconds: u64) -> Arc<TrackMeta> {
    let mut meta = TrackMeta::placeholder(Path::new(path));
    meta.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
    Arc::new(meta)
}

fn at(seconds: u64) -> Option<SystemTime> {
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
}

#[gpui_kit::test]
fn added_time_sort_puts_the_newest_first(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let _window = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    let view = slot.borrow().clone().expect("视图没有建出来");
    let titles = cx.update(|app| {
        view.update(app, |view, _cx| {
            let list = &mut view.playlists[0];
            // 歌单记录的加入时间优先于文件修改时间：b 的文件更新，但它是先加的。
            list.push_at(stamped("a.mp3", 100), at(500));
            list.push_at(stamped("b.mp3", 900), at(100));
            list.push_at(stamped("c.mp3", 200), at(300));
            // 没有记录（旧库文件）时退回文件修改时间。
            list.push_at(stamped("d.mp3", 400), None);
            // 时间一点都读不到的曲目垫底，而不是抢到开头。
            list.push_at(Arc::new(TrackMeta::placeholder(Path::new("e.mp3"))), None);
            view.sort = SortKey::Added;
            view.sort_desc = true;
            view.refresh_view();
            view.visible_tracks()
                .iter()
                .map(|track| track.title.clone())
                .collect::<Vec<_>>()
        })
    });

    assert_eq!(
        titles,
        vec!["a", "d", "c", "b", "e"],
        "添加时间新的在前，没有时间的垫底"
    );
}

#[gpui_kit::test]
fn clicking_a_column_header_sorts_and_flips_direction(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = window_with_view(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.playlists[0].tracks = vec![
                tagged("a.mp3", "夜曲", "周杰伦", ""),
                tagged("b.mp3", "Lemon", "米津玄師", ""),
                tagged("c.mp3", "晴天", "周杰伦", ""),
            ];
            view.refresh_view();
        });
    });

    let titles = |app: &mut gpui_kit::App| -> Vec<String> {
        view.read(app)
            .visible_tracks()
            .iter()
            .map(|track| track.title.clone())
            .collect()
    };

    // 标题列：第一次升序，第二次翻转成降序。
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("sort:title", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(cx.update(|app| titles(app)), vec!["Lemon", "夜曲", "晴天"]);
    assert_eq!(
        cx.update(|app| view.read(app).sort),
        SortKey::Title,
        "表头点击要落到排序状态上"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("sort:title", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(cx.update(|app| titles(app)), vec!["晴天", "夜曲", "Lemon"]);
    assert!(
        cx.update(|app| view.read(app).sort_desc),
        "再点一次应当翻转"
    );

    // 换一列从头开始：歌手升序。
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("sort:artist", cx);
        window.render_frame(cx);
    })
    .unwrap();
    let names = cx.update(|app| titles(app));
    let (sort, desc) = cx.update(|app| {
        let view = view.read(app);
        (view.sort, view.sort_desc)
    });
    assert_eq!(sort, SortKey::Artist);
    assert!(!desc, "换列时按这一列的默认方向起步");
    assert_eq!(names, vec!["夜曲", "晴天", "Lemon"], "同歌手保持原顺序");
}
