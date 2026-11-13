//! 播放列表：播放全部换队列、添加全部追加、外部打开只进队列、批量操作、抽屉面板。

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 带进了作用域；这一行把 std 的 `#[test]` 拿回来。
use core::prelude::v1::test;

use super::super::view::PlayerView;
use super::harness::{samples, tagged, window_with_view};

/// 队列里的曲名，按顺序。断言用它比直接比元数据好读。
fn queue_titles(view: &PlayerView) -> Vec<String> {
    view.queue.iter().map(|track| track.title.clone()).collect()
}

#[gpui_kit::test]
fn play_all_replaces_the_play_queue(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.playlists[0].tracks =
                vec![tagged("a.mp3", "a", "x", ""), tagged("b.mp3", "b", "x", "")];
            view.refresh_view();
            view.create_playlist("第二张".into(), cx);
            view.playlists[1].tracks = vec![tagged("c.mp3", "c", "x", "")];
            view.refresh_view();
            // 模拟「之前从第一张播过」：队列里还留着旧曲目。
            view.queue = vec![tagged("a.mp3", "a", "x", ""), tagged("b.mp3", "b", "x", "")];
            view.play_all(window, cx);
        })
    })
    .unwrap();

    let (titles, current) = cx.update(|app| {
        let view = view.read(app);
        (
            queue_titles(view),
            view.playing.as_ref().map(|t| t.title.clone()),
        )
    });
    assert_eq!(
        titles,
        vec!["c"],
        "播放全部要清掉旧队列，只留这张歌单的曲目"
    );
    assert_eq!(current.as_deref(), Some("c"), "播放全部从第一首开始播");
}

#[gpui_kit::test]
fn add_all_to_queue_appends_and_skips_duplicates(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.playlists[0].tracks =
                vec![tagged("a.mp3", "a", "x", ""), tagged("b.mp3", "b", "x", "")];
            view.refresh_view();
            view.play_all(window, cx);
            view.create_playlist("第二张".into(), cx);
            view.playlists[1].tracks =
                vec![tagged("b.mp3", "b", "x", ""), tagged("c.mp3", "c", "x", "")];
            view.refresh_view();
            // 第二张与播放列表有一首重合（b），只该补进 c。
            view.add_all_to_queue(window, cx);
        })
    })
    .unwrap();

    assert_eq!(
        cx.update(|app| queue_titles(view.read(app))),
        vec!["a", "b", "c"],
        "添加全部是追加，并且跳过已在播放列表里的曲目"
    );

    // 再加一次：全都在了，队列不能变长。
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.add_all_to_queue(window, cx))
    })
    .unwrap();
    assert_eq!(
        cx.update(|app| queue_titles(view.read(app))),
        vec!["a", "b", "c"],
        "重复点「添加全部」不该灌进重复曲目"
    );
}

#[gpui_kit::test]
fn play_next_inserts_the_playlist_after_the_current_track(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            // 当前歌单：a、b；播放列表正在放 a。
            view.playlists[0].tracks =
                vec![tagged("a.mp3", "a", "x", ""), tagged("b.mp3", "b", "x", "")];
            view.refresh_view();
            view.create_playlist("待播".into(), cx);
            view.playlists[1].tracks =
                vec![tagged("x.mp3", "x", "x", ""), tagged("y.mp3", "y", "x", "")];
            view.refresh_view();
            view.queue = view.playlists[0].tracks.clone();
            view.playing = view.queue.first().cloned();
            view.queue_playlist_next(1, window, cx);
        })
    })
    .unwrap();

    let (titles, current) = cx.update(|app| {
        let view = view.read(app);
        (
            queue_titles(view),
            view.playing.as_ref().map(|t| t.title.clone()),
        )
    });
    assert_eq!(
        titles,
        vec!["a", "x", "y", "b"],
        "整张歌单应当插到当前曲目后面，其余顺序不变"
    );
    assert_eq!(current.as_deref(), Some("a"), "当前这首不能被换掉");

    // 再点一次：允许重复，用户就是想马上再听一遍这张表。
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.queue_playlist_next(1, window, cx))
    })
    .unwrap();
    assert_eq!(
        cx.update(|app| queue_titles(view.read(app))),
        vec!["a", "x", "y", "x", "y", "b"],
        "「下一首播放」不去重"
    );
}

#[gpui_kit::test]
fn play_next_with_an_empty_queue_starts_playing(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.playlists[0].tracks = vec![tagged("x.mp3", "x", "x", "")];
            view.refresh_view();
            view.queue_playlist_next(0, window, cx);
        })
    })
    .unwrap();

    let (titles, current) = cx.update(|app| {
        let view = view.read(app);
        (
            queue_titles(view),
            view.playing.as_ref().map(|t| t.title.clone()),
        )
    });
    assert_eq!(titles, vec!["x"], "空队列时「下一首播放」就等于开始播");
    assert_eq!(current.as_deref(), Some("x"));
}

#[gpui_kit::test]
fn opening_external_audio_appends_to_the_queue(cx: &mut TestAppContext) {
    let paths = samples();
    if paths.len() < 2 {
        return;
    }
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            // 测试不要碰真实的歌单文件。
            view.library_path = None;
            view.open_external(vec![paths[0].clone()], window, cx);
        })
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.open_external(vec![paths[1].clone()], window, cx);
        })
    })
    .unwrap();

    let (queued, listed, lists) = cx.update(|app| {
        let view = view.read(app);
        (
            view.queue.len(),
            view.active_tracks().len(),
            view.playlists.len(),
        )
    });
    assert_eq!(queued, 2, "再打开一个外部文件应当追加到播放列表");
    assert_eq!(listed, 0, "外部文件只进播放列表，不进歌单");
    assert_eq!(lists, 1, "打开外部文件不该在「我的歌单」里多出一张表");
}

#[gpui_kit::test]
fn the_more_menu_starts_batch_mode(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.playlists[0].tracks = vec![
                tagged("a.mp3", "a", "x", ""),
                tagged("b.mp3", "b", "x", ""),
                tagged("c.mp3", "c", "x", ""),
            ];
            view.refresh_view();
        })
    });

    // 三点按钮 → 菜单第一项「批量操作」。
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("playlist-more-button", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(
        cx.update_window(handle.into(), |_, window, _| window
            .try_find("popup-menu")
            .is_some())
            .unwrap(),
        "三点按钮应当弹出菜单"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(
        cx.update(|app| view.read(app).batch.is_some()),
        "选「批量操作」应当进入多选模式"
    );
    assert!(
        cx.update_window(handle.into(), |_, window, _| window
            .try_find("batch-remove")
            .is_some())
            .unwrap(),
        "多选模式下要出现批量工具条"
    );
}

#[gpui_kit::test]
fn batch_remove_drops_the_selected_tracks(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.playlists[0].tracks = vec![
                tagged("a.mp3", "a", "x", ""),
                tagged("b.mp3", "b", "x", ""),
                tagged("c.mp3", "c", "x", ""),
            ];
            view.refresh_view();
            view.batch = Some(Default::default());
        })
    });

    // 多选模式下点行只改选择，不播放。
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("track:0", cx);
        window.click("track:2", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(cx.update(|app| view.read(app).batch_len()), 2);
    assert!(
        cx.update(|app| view.read(app).playing.is_none()),
        "多选时点行不该开始播放"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("batch-remove", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let (titles, batch) = cx.update(|app| {
        let view = view.read(app);
        (
            view.active_tracks()
                .iter()
                .map(|track| track.title.clone())
                .collect::<Vec<_>>(),
            view.batch.is_some(),
        )
    });
    assert_eq!(titles, vec!["b"], "只留下没被选中的那首");
    assert!(!batch, "批量操作完成后退出多选");
}

#[gpui_kit::test]
fn the_head_pencil_renames_the_current_playlist(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<PlayerView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle = super::harness::root_window(cx, slot.clone());
    let view = slot.borrow().clone().expect("视图没有建出来");

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("rename-playlist", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(
        cx.update_window(handle.into(), |_, window, cx| window.has_active_dialog(cx))
            .unwrap(),
        "点歌单名旁边的铅笔应当弹出改名框"
    );

    let _ = view;
}

/// 摆一个两首曲目的播放列表，并把它填进队列（不开始播，免得依赖音频设备）。
fn queue_of_two(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::WindowHandle<super::harness::Harness>,
    Entity<PlayerView>,
) {
    let (handle, view) = window_with_view(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.queue = vec![tagged("a.mp3", "a", "x", ""), tagged("b.mp3", "b", "x", "")];
        })
    });
    (handle, view)
}

#[gpui_kit::test]
fn the_queue_panel_lists_the_play_queue(cx: &mut TestAppContext) {
    let (handle, view) = queue_of_two(cx);

    // 默认收着：抽屉按钮点一下才出来。
    assert!(!cx.update(|app| view.read(app).queue_open));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("queue-toggle", cx);
        window.render_frame(cx);
    })
    .unwrap();

    assert!(
        cx.update(|app| view.read(app).queue_open),
        "点队列按钮应当拉开抽屉"
    );
    assert!(
        cx.update_window(handle.into(), |_, window, _| window
            .try_find("queue-row:0")
            .is_some())
            .unwrap(),
        "抽屉里应当列出播放列表的每一首"
    );
}

/// 队列几百首时抽屉要能滚：滚动条是后加的一层覆盖，别把列表的滚动吞掉。
#[gpui_kit::test]
fn a_long_queue_still_scrolls_in_the_panel(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.queue = (0..200)
                .map(|index| tagged(&format!("{index}.mp3"), &format!("曲目 {index}"), "x", ""))
                .collect();
            view.queue_open = true;
        })
    });

    // 滚三行之后第 0 行会被移出可见区间，所以盯第 1 行的位置。
    let second_row_top = |cx: &mut TestAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("queue-row:1").bounds().origin.y
        })
        .unwrap()
    };
    let before = second_row_top(cx);

    // 滚动条是一层绝对定位的覆盖：它得铺满列表高度，否则那根条根本没地方画。
    let scrollbar = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("queue-scrollbar").bounds()
        })
        .unwrap();
    assert!(
        scrollbar.size.height > px(100.0),
        "滚动条要铺满整个列表，实际只有 {:?}",
        scrollbar.size
    );

    cx.update_window(handle.into(), |_, window, cx| {
        window.scroll("queue-row:0", ScrollDelta::Lines(point(0.0, -3.0)), cx);
    })
    .unwrap();

    assert!(second_row_top(cx) < before, "装不下的队列要能靠滚轮往下滚");
}

#[gpui_kit::test]
fn clicking_a_queue_row_plays_that_track(cx: &mut TestAppContext) {
    let (handle, view) = queue_of_two(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, _cx| view.queue_open = true);
        window.render_frame(cx);
        window.click("queue-row:1", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let current = cx.update(|app| {
        view.read(app)
            .playing
            .as_ref()
            .map(|track| track.title.clone())
    });
    assert_eq!(current.as_deref(), Some("b"), "点哪一首就放哪一首");
}

#[gpui_kit::test]
fn clearing_the_queue_empties_it(cx: &mut TestAppContext) {
    let (handle, view) = queue_of_two(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, _cx| view.queue_open = true);
        window.render_frame(cx);
        window.click("queue-clear", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let (len, current) = cx.update(|app| {
        let view = view.read(app);
        (view.queue.len(), view.playing.is_some())
    });
    assert_eq!(len, 0, "清空之后队列里不该还有曲目");
    assert!(!current, "清空之后也不该还显示在播");
}

#[gpui_kit::test]
fn collecting_the_queue_into_a_playlist_skips_duplicates(cx: &mut TestAppContext) {
    let (_handle, view) = queue_of_two(cx);
    let first = cx.update(|app| view.read(app).playlists[0].id);
    // 歌单里已经有 a 了，收藏应当只补进 b。
    cx.update(|app| {
        view.update(app, |view, _cx| {
            view.playlists[0].tracks = vec![tagged("a.mp3", "a", "x", "")];
            view.refresh_view();
        })
    });

    cx.update(|app| view.update(app, |view, cx| view.collect_queue_to(first, cx)));

    let titles = cx.update(|app| {
        view.read(app)
            .active_tracks()
            .iter()
            .map(|track| track.title.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(titles, vec!["a", "b"], "已有的 a 不重复收，只补进 b");
}

#[gpui_kit::test]
fn right_clicking_a_playlist_row_keeps_the_current_one(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update(|app| {
        view.update(app, |view, cx| {
            view.create_playlist("第二张".into(), cx);
            // 回到第一张，再对第二张右键。
            view.switch_playlist(0, cx);
        })
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("playlist-tab:1", cx);
        window.render_frame(cx);
    })
    .unwrap();

    assert_eq!(
        cx.update(|app| view.read(app).active),
        0,
        "右键只弹菜单，不该把当前选中的歌单换掉"
    );
}
