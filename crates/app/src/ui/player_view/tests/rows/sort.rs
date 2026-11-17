//! 排序：加入时间的取舍规则，以及表头点击怎么切换列与方向。

use std::cell::RefCell;
use std::path::Path;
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

use super::super::super::queue::SortKey;
use super::super::super::view::PlayerView;
use super::super::harness::{Harness, tagged, window_with_view};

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
