//! 行序：拖动换序、落点决定位置、越界落点不动。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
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
use super::super::harness::{Harness, samples};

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
