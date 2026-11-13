//! 播放动作：点行、点播放、打开文件、去重。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::TestAppContext;
use gpui_kit::component::slider::{SliderEvent, SliderValue};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

use ngy_audio_engine::meta::TrackMeta;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
// 这一行把 std 的那个拿回来。
use core::prelude::v1::test;

use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::harness::{Harness, samples};

#[gpui_kit::test]
fn clicking_a_row_switches_the_current_track(cx: &mut TestAppContext) {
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
    let state = cx.update(|app| {
        let view = view.read(app);
        (view.active_tracks().len(), view.current_index())
    });
    assert_eq!(state.0, 3, "三首样本都该进列表");
    assert_eq!(state.1, Some(0), "加载完成后应当从第一首开始");

    cx.update_window(handle.into(), |_, window, cx| {
        // 点第二行。命中测试要真的落在那一行上，否则这里会直接报错。
        window.click("track:1", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let current = cx.update(|app| view.read(app).current_index());
    assert_eq!(current, Some(1), "点第二行之后当前曲目应当是它");
}

/// 刚打开程序时列表是从磁盘恢复的，没有任何当前曲目：点播放不能没反应。
#[gpui_kit::test]
fn play_button_starts_the_first_track_when_nothing_is_current(cx: &mut TestAppContext) {
    let paths = samples();
    if paths.len() < 2 {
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

    let view = slot.borrow().clone().expect("视图没有建出来");
    // 删掉正在播的那首：列表还在、引擎也还有队列，但没有当前曲目。
    cx.update(|app| view.update(app, |view, cx| view.remove_track(0, cx)));
    assert_eq!(
        cx.update(|app| view.read(app).current_index()),
        None,
        "删掉正在播的那首之后不该还有当前曲目"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("play-slot", cx);
    })
    .unwrap();

    assert_eq!(
        cx.update(|app| view.read(app).current_index()),
        Some(0),
        "没有当前曲目时，点播放应当从列表第一首开始"
    );
}

#[gpui_kit::test]
fn opening_a_file_switches_to_it_immediately(cx: &mut TestAppContext) {
    let paths = samples();
    if paths.len() < 3 {
        eprintln!("跳过：缺少 testdata 样本");
        return;
    }

    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let first_two = paths[..2].to_vec();
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                view.add_paths(first_two.clone(), false, window, cx)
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
    assert_eq!(cx.update(|app| view.read(app).current_index()), Some(0));

    let third = paths[2].clone();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.add_paths(vec![third], true, window, cx));
    })
    .unwrap();

    assert_eq!(
        cx.update(|app| view.read(app).current_index()),
        Some(2),
        "打开文件后应当直接播它，而不是只加进列表"
    );
}

/// 外部打开是累积的：第二次打开的文件接在第一次后面，前面的曲目不能被冲掉。
#[gpui_kit::test]
fn opening_another_file_keeps_the_earlier_ones(cx: &mut TestAppContext) {
    let paths = samples();
    if paths.len() < 3 {
        eprintln!("跳过：缺少 testdata 样本");
        return;
    }

    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let opened = paths[..3].to_vec();
    let handle = {
        let slot = slot.clone();
        let first = opened[0].clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| view.open_external(vec![first], window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    let view = slot.borrow().clone().expect("视图没有建出来");
    for path in opened.iter().skip(1) {
        let path = path.clone();
        cx.update_window(handle.into(), |_, window, cx| {
            view.update(cx, |view, cx| view.open_external(vec![path], window, cx));
        })
        .unwrap();
    }

    let (tracks, current, listed) = cx.update(|app| {
        let view = view.read(app);
        (
            view.queue
                .iter()
                .map(|track| track.path.clone())
                .collect::<Vec<_>>(),
            view.queue_position(),
            view.active_tracks().len(),
        )
    });
    assert_eq!(tracks, opened, "之前打开过的文件都要留在播放列表里");
    assert_eq!(current, Some(2), "每次打开都要切到新来的那一首");
    assert_eq!(listed, 0, "外部打开的文件不该进歌单");
}

#[gpui_kit::test]
fn the_same_file_cannot_enter_a_playlist_twice(cx: &mut TestAppContext) {
    let paths = samples();
    if paths.len() < 3 {
        eprintln!("跳过：缺少 testdata 样本");
        return;
    }

    cx.update(gpui_kit::init);

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        let first = paths[0].clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            view.update(cx, |view, cx| {
                view.add_paths(vec![first.clone()], false, window, cx);
                // 再从「文件」按钮加一次同一个文件：不该多出一行。
                view.add_paths(vec![first], false, window, cx);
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
    assert_eq!(
        cx.update(|app| view.read(app).active_tracks().len()),
        1,
        "同一个文件只能进列表一次"
    );
}

/// 刚进时间线时引擎应当是停着的，底部图标才不会被误显示成「暂停」。
///
/// 之前的写法让底部按钮一直读播放列表的快照：时间线模式下 `tick` 提前返回，
/// 快照不再更新，图标就永远停在「播放」。
#[gpui_kit::test]
fn timeline_engine_is_idle_until_play_is_pressed(cx: &mut TestAppContext) {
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
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(ViewMode::Timeline, window, cx)
        });
        window.render_frame(cx);
    })
    .unwrap();

    let daw = cx.update(|app| {
        view.read(app)
            .daw
            .as_ref()
            .map(|engine| (engine.is_playing(), engine.error()))
    });
    let Some((playing, error)) = daw else {
        eprintln!("跳过：没有可用的音频输出设备");
        return;
    };
    assert_eq!(error, None, "刚进时间线不该有引擎错误");
    assert!(!playing, "刚进时间线时不该已经在播");
}

#[gpui_kit::test]
fn timeline_slider_previews_then_seeks_and_arrow_keys_move(cx: &mut TestAppContext) {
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
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            let mut meta = TrackMeta::placeholder(Path::new("mix.wav"));
            meta.duration = Some(Duration::from_secs(30));
            view.add_track_from_meta(&meta, window, cx);
            view.set_view_mode(ViewMode::Timeline, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    if cx.update(|app| view.read(app).daw.is_none()) {
        eprintln!("跳过：没有可用的音频输出设备");
        return;
    }

    // 拖到 1/4 只更新预览，不应立刻重开各轨解码器。
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |view, cx| {
            view.progress.update(cx, |_, cx| {
                cx.emit(SliderEvent::Change(SliderValue::Single(0.25)));
            });
        });
    })
    .unwrap();
    let (scrubbing, preview, actual) = cx.update(|app| {
        let view = view.read(app);
        (
            view.scrubbing,
            view.daw_position(),
            view.daw.as_ref().map(|engine| engine.position_seconds()),
        )
    });
    assert!(scrubbing);
    assert_eq!(preview, 7.5);
    assert_eq!(actual, Some(0.0), "拖动中不该真的 seek");

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |view, cx| {
            view.progress.update(cx, |_, cx| {
                cx.emit(SliderEvent::Release(SliderValue::Single(0.5)));
            });
        });
    })
    .unwrap();
    assert!(!cx.update(|app| view.read(app).scrubbing));

    let mut actual = 0.0;
    for _ in 0..50 {
        actual = cx.update(|app| {
            view.read(app)
                .daw
                .as_ref()
                .map(|engine| engine.position_seconds())
                .unwrap_or(0.0)
        });
        if (actual - 15.0).abs() < 0.1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!((actual - 15.0).abs() < 0.1, "实际定位到 {actual}");

    // 时间线里的普通左方向键走 DAW，从 15 秒退到 10 秒。
    cx.simulate_keystrokes(handle.into(), "left");
    let target = cx.update(|app| view.read(app).daw_position());
    assert_eq!(target, 10.0);

    // 横向滚动 2 秒后，点标尺内容的 5 秒刻度仍应定位到 5 秒。
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.timeline_scroll.set_offset(point(px(48.0), px(0.0)));
            cx.notify();
        });
        window.render_frame(cx);
        window.click_at("daw-ruler", point(px(120.0), px(10.0)), cx);
    })
    .unwrap();
    let target = cx.update(|app| view.read(app).daw_position());
    assert_eq!(target, 5.0);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |view, cx| {
            // 没选区时不能开循环。
            view.toggle_selection_loop(cx);
            assert!(!view.loop_selection);

            let rate = u64::from(view.project.sample_rate);
            view.export_range = Some((2 * rate, 3 * rate));
            view.toggle_selection_loop(cx);
            assert!(view.loop_selection);

            // 循环中点击选区外，从起点继续；微调后仍保持循环并立即同步。
            view.daw_seek_to(5.0, cx);
            assert_eq!(view.daw_position(), 2.0);
            view.nudge_export_range(false, 1, cx);
            assert!(view.loop_selection);
            assert!(!view.loop_sync_pending);
        });
    })
    .unwrap();

    cx.simulate_keystrokes(handle.into(), "l");
    assert!(!cx.update(|app| view.read(app).loop_selection));
}
