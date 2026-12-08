//! 桌面歌词：底栏那个开关能开出置顶窗，窗口里的字跟着高亮行走。

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::TestAppContext;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
// 这一行把 std 的那个拿回来。
use core::prelude::v1::test;

use ngy_audio_engine::meta::TrackMeta;

use super::super::lyrics::{LyricLine, Lyrics};
use super::harness::window_with_view;

fn track() -> Arc<TrackMeta> {
    let mut meta = TrackMeta::placeholder(std::path::Path::new("song.flac"));
    meta.title = "歌名".into();
    Arc::new(meta)
}

fn lyrics() -> Lyrics {
    Lyrics::new(
        "song.lrc".into(),
        vec![
            LyricLine {
                time: Some(Duration::from_secs(2)),
                text: "第一句".into(),
            },
            LyricLine {
                time: Some(Duration::from_secs(5)),
                text: "第二句".into(),
            },
        ],
    )
}

#[gpui_kit::test]
fn desktop_lyrics_window_follows_the_current_line(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update(|app| {
        view.update(app, |view, _cx| {
            // 测试不要碰真实的歌单文件。
            view.library_path = None;
            view.playing = Some(track());
            view.lyrics = Some(lyrics());
            // 前奏：当前句还没有，第一句该先挂在「下一句」上。
            view.lyric_line = None;
        });
    });

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.toggle_desktop_lyrics(window, cx));
    })
    .expect("主窗口没跑起来");
    cx.run_until_parked();

    assert!(
        cx.update(|app| view.read(app).desktop_lyrics.is_some()),
        "点开关应当开出一个桌面歌词窗口"
    );

    let lines = |cx: &mut TestAppContext| {
        cx.update(|app| {
            let entity = view
                .read(app)
                .desktop_lyrics
                .clone()
                .expect("桌面歌词窗口还在");
            let view = entity.read(app);
            (view.lines().0.to_string(), view.lines().1.to_string())
        })
    };
    assert_eq!(lines(cx), (String::new(), "第一句".to_string()));

    // 推一拍：窗口里的两行要跟着高亮行走。
    cx.update(|app| {
        view.update(app, |view, cx| {
            view.follow_lyrics(2.5);
            view.sync_desktop_lyrics(cx);
        })
    });
    assert_eq!(lines(cx), ("第一句".to_string(), "第二句".to_string()));

    // 再点一次：窗口收掉，底栏的开关也跟着复位。
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.toggle_desktop_lyrics(window, cx));
    })
    .expect("主窗口没跑起来");
    cx.run_until_parked();
    let (open, handle_left) = cx.update(|app| {
        let view = view.read(app);
        (
            view.desktop_lyrics.is_some(),
            view.desktop_lyrics_window.is_some(),
        )
    });
    assert!(!open && !handle_left, "关掉之后不该留下窗口句柄");
}
