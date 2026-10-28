//! 歌词：旁挂文件自动加载、当前行跟随、换歌后清空。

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

use super::super::view::PlayerView;
use super::harness::Harness;

/// 造一个临时目录，里面放一首「曲目」（不需要真的能解码，歌词只认文件名）。
fn temp_track(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "ngy-audio-player-lyrics-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("应当能建临时目录");
    let audio = dir.join(format!("{name}.flac"));
    (dir, audio)
}

#[gpui_kit::test]
fn sidecar_lyrics_follow_the_current_track(cx: &mut TestAppContext) {
    let (dir, audio) = temp_track("auto");
    std::fs::write(
        audio.with_extension("lrc"),
        "[00:02.00]第一句\n[00:05.00]第二句\n",
    )
    .expect("应当能写临时歌词");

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
    let track = Arc::new(TrackMeta::placeholder(&audio));

    cx.update(|app| {
        view.update(app, |view, cx| {
            // 测试不要碰真实的播放列表文件。
            view.library_path = None;
            view.playing = Some(track.clone());
            view.open_lyrics(&track, cx);
        });
    });
    cx.run_until_parked();

    let (lines, current) = cx.update(|app| {
        let view = view.read(app);
        (
            view.lyrics.as_ref().map(|lyrics| lyrics.lines().len()),
            view.lyric_line,
        )
    });
    assert_eq!(lines, Some(2), "同名 .lrc 应当被自动读出来");
    assert_eq!(current, None, "位置还在 0，前奏没有可高亮的行");

    cx.update(|app| view.update(app, |view, _cx| view.follow_lyrics(5.5)));
    assert_eq!(
        cx.update(|app| view.read(app).lyric_line),
        Some(1),
        "5.5 秒时应当高亮第二句"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("lyric:0").is_some(), "歌词行应当渲染出来");
        assert!(window.try_find("lyric:1").is_some());
        assert!(window.try_find("lyric:2").is_none(), "只应渲染已有的行");
    })
    .unwrap();

    // 换到没有歌词的曲目：面板要清空，不能把上一首的词留在屏幕上。
    let (other_dir, other) = temp_track("no-lyrics");
    let other = Arc::new(TrackMeta::placeholder(&other));
    cx.update(|app| {
        view.update(app, |view, cx| {
            view.playing = Some(other.clone());
            view.open_lyrics(&other, cx);
        });
    });
    cx.run_until_parked();

    let (lyrics, current) = cx.update(|app| {
        let view = view.read(app);
        (view.lyrics.is_some(), view.lyric_line)
    });
    assert!(!lyrics, "新曲目没有歌词就应当显示空状态");
    assert_eq!(current, None);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("lyric:0").is_none());
    })
    .unwrap();

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other_dir);
}
