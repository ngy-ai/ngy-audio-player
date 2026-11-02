//! 队列模型与底部播放方式按钮的测试。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

use ngy_audio_engine::{QueueMode, Repeat};

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
use core::prelude::v1::test;

use super::super::queue::PlayMode;
use super::super::view::PlayerView;
use super::harness::Harness;

#[test]
fn play_modes_use_distinct_icons() {
    let icons = [
        PlayMode::Shuffle.icon(),
        PlayMode::All.icon(),
        PlayMode::One.icon(),
        PlayMode::Off.icon(),
    ];
    for (index, icon) in icons.iter().enumerate() {
        assert!(
            !icons[index + 1..].contains(icon),
            "四种播放方式的图标必须能区分"
        );
    }
}

#[test]
fn play_modes_use_distinct_labels() {
    let labels: Vec<&str> = [
        PlayMode::Shuffle,
        PlayMode::All,
        PlayMode::One,
        PlayMode::Off,
    ]
    .iter()
    .map(|mode| mode.label())
    .collect();
    for (index, label) in labels.iter().enumerate() {
        assert!(
            !labels[index + 1..].contains(label),
            "四种播放方式的文案必须能区分"
        );
    }
}

#[test]
fn one_button_walks_through_every_mode_and_wraps() {
    // 按钮只有「切到下一个」，按回来的顺序必须和界面上写的顺序一致。
    let mut mode = PlayMode::Shuffle;
    let order = [
        PlayMode::All,
        PlayMode::One,
        PlayMode::Off,
        PlayMode::Shuffle,
    ];
    for expected in order {
        mode = mode.next();
        assert_eq!(mode, expected);
    }
}

/// 底部只有一个播放方式按钮：连点它应当走完四种模式再回到起点。
#[gpui_kit::test]
fn the_transport_button_cycles_play_modes(cx: &mut TestAppContext) {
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
    assert_eq!(
        cx.update(|app| view.read(app).play_mode),
        PlayMode::All,
        "默认应当是列表循环"
    );

    for expected in [
        PlayMode::One,
        PlayMode::Off,
        PlayMode::Shuffle,
        PlayMode::All,
    ] {
        cx.update_window(handle.into(), |_, window, cx| {
            // 命中测试要真的落在按钮上，否则这里直接报错。
            window.click("play-mode", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            cx.update(|app| view.read(app).play_mode),
            expected,
            "点一次应当切到 {expected:?}"
        );
    }
}

#[test]
fn only_shuffle_and_repeat_are_sent_to_the_engine() {
    // 顺序播放真的会在列表末尾停下；随机固定配列表循环。
    assert_eq!(
        PlayMode::Shuffle.queue(),
        QueueMode {
            repeat: Repeat::All,
            shuffle: true
        }
    );
    assert_eq!(
        PlayMode::All.queue(),
        QueueMode {
            repeat: Repeat::All,
            shuffle: false
        }
    );
    assert_eq!(
        PlayMode::One.queue(),
        QueueMode {
            repeat: Repeat::One,
            shuffle: false
        }
    );
    assert_eq!(
        PlayMode::Off.queue(),
        QueueMode {
            repeat: Repeat::Off,
            shuffle: false
        }
    );
}
