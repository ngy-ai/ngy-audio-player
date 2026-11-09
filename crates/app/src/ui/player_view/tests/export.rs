//! 工程导出入口：空工程不弹保存框，标尺上拖动能框出区间。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进了作用域，会盖掉 std 的 `#[test]`。
use core::prelude::v1::test;

use ngy_audio_engine::export::BitDepth;
use ngy_audio_engine::meta::TrackMeta;
use ngy_daw::engine::Normalize;
use ngy_daw::project::Clip;

use super::super::menu::MenuAction;
use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::harness::Harness;

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn open_view(cx: &mut TestAppContext) -> (gpui_kit::WindowHandle<Harness>, Entity<PlayerView>) {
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
    (handle, view)
}

#[gpui_kit::test]
fn exporting_an_empty_project_reports_instead_of_opening_a_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.render_project_dialog(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        assert!(view.render_job.is_none(), "空工程不该真的开始导出");
        assert!(view.dialog_open.is_none(), "空工程不该弹保存框");
        let (text, _) = view.notice.clone().expect("应当给一条提示");
        assert!(text.contains("还没有片段"), "提示内容：{text}");
    });
}

#[gpui_kit::test]
fn export_normalize_cycles_through_the_three_modes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            assert_eq!(view.export_normalize, Normalize::Off, "默认不归一化");
            view.run_menu_action(MenuAction::CycleExportNormalize, window, cx);
            assert_eq!(view.export_normalize, Normalize::Peak { target_db: -1.0 });
            view.run_menu_action(MenuAction::CycleExportNormalize, window, cx);
            assert_eq!(
                view.export_normalize,
                Normalize::Loudness { target_lufs: -14.0 }
            );
            // 转一圈要回到关闭，不能卡在最后一个状态上。
            view.run_menu_action(MenuAction::CycleExportNormalize, window, cx);
            assert_eq!(view.export_normalize, Normalize::Off);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn export_depth_toggles_between_16_and_24_bit(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            assert_eq!(view.export_depth, BitDepth::Bits16, "默认 16 bit");
            view.run_menu_action(MenuAction::CycleExportDepth, window, cx);
            assert_eq!(view.export_depth, BitDepth::Bits24);
            // 只有两档，再点一下要回到 16 bit。
            view.run_menu_action(MenuAction::CycleExportDepth, window, cx);
            assert_eq!(view.export_depth, BitDepth::Bits16);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn auditioning_an_export_adds_it_back_to_the_list(cx: &mut TestAppContext) {
    let Some(sample) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.add_track_from_meta(&TrackMeta::placeholder(&sample), window, cx);
            view.set_view_mode(ViewMode::Timeline, window, cx);
            // 假装刚导出过这个文件。
            view.last_export = Some(sample.clone());
            view.audition_last_export(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        assert_eq!(view.mode, ViewMode::Player, "试听要切回播放列表");
        let paths: Vec<_> = view
            .active_tracks()
            .iter()
            .map(|t| t.path.clone())
            .collect();
        assert!(
            paths.iter().any(|path| path == &sample),
            "导出的文件应当被加进列表：{paths:?}"
        );
    });
}

#[gpui_kit::test]
fn auditioning_without_an_export_explains_itself(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.audition_last_export(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        let (text, _) = view.notice.clone().expect("应当给一条提示");
        assert!(text.contains("还没有导出过"), "提示内容：{text}");
    });
}

#[gpui_kit::test]
fn revealing_without_an_export_explains_itself(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.reveal_last_export(cx));
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        let (text, _) = view.notice.clone().expect("应当给一条提示");
        assert!(text.contains("还没有导出过"), "提示内容：{text}");
    });
}

#[gpui_kit::test]
fn dragging_the_ruler_sets_an_export_range(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            // 30 秒的假曲目：只要时长够，画布上就有刻度；这一步不解码。
            let mut meta = TrackMeta::placeholder(Path::new("mix.wav"));
            meta.duration = Some(Duration::from_secs(30));
            view.add_track_from_meta(&meta, window, cx);
            view.set_view_mode(ViewMode::Timeline, window, cx);
        });
        window.render_frame(cx);

        let ruler = window
            .try_find("daw-ruler")
            .expect("标尺没有渲染出来")
            .bounds();
        // 默认 24 px/秒：两端都落在整秒附近 2 像素处，应当吸到 0 – 10 秒。
        let from = point(ruler.origin.x + px(2.0), ruler.center().y);
        let to = point(ruler.origin.x + px(242.0), ruler.center().y);
        window.drag(from, to, cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        let (start, end) = view.export_range.expect("拖动之后应当有选区");
        assert_eq!(start, 0, "起点应当吸附到 0 秒");
        assert_eq!(
            end,
            10 * u64::from(view.project.sample_rate),
            "终点应当吸附到 10 秒"
        );
        assert_eq!(view.daw_position(), 0.0, "框选不应同时移动播放头");
    });
}

#[gpui_kit::test]
fn selection_edges_use_the_same_snap_context_as_clips(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            let mut meta = TrackMeta::placeholder(Path::new("mix.wav"));
            meta.duration = Some(Duration::from_secs(30));
            view.add_track_from_meta(&meta, window, cx);
            view.set_view_mode(ViewMode::Timeline, window, cx);
            // 1.25 秒处放一条片段：选区端点走的正是片段拖动那套候选。
            let extra = view.project.add_track("额外");
            view.project
                .add_clip(extra, Clip::new("extra.wav".into(), 60_000, 48_000))
                .expect("轨还在");

            // 1.375 秒的落点离 1.25 秒只有 3 像素，应当吸过去。
            view.set_export_range(33.0, 249.0, false, cx);
            let (start, end) = view.export_range.expect("应当有选区");
            assert_eq!(start, 60_000, "端点要吸到片段起点");
            assert_eq!(end, 498_000, "10.375 秒附近没有目标，保留落点");

            // 按住 Shift：既不吸附也不套网格。
            view.set_export_range(33.0, 249.0, true, cx);
            let (start, _) = view.export_range.expect("应当有选区");
            assert_eq!(start, 66_000, "细调应保留落点本身");
        });
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_selection_keeps_loop_and_applies_it_on_drop(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            let mut meta = TrackMeta::placeholder(Path::new("mix.wav"));
            meta.duration = Some(Duration::from_secs(30));
            view.add_track_from_meta(&meta, window, cx);
            view.set_view_mode(ViewMode::Timeline, window, cx);
            if view.daw.is_none() {
                return;
            }
            let rate = u64::from(view.project.sample_rate);
            view.export_range = Some((20 * rate, 25 * rate));
            view.toggle_selection_loop(cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    if !cx.update(|app| view.read(app).loop_selection) {
        eprintln!("跳过：没有可用的音频输出设备");
        return;
    }

    let from = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let ruler = window.try_find("daw-ruler").expect("找不到标尺").bounds();
            point(ruler.origin.x + px(2.0), ruler.center().y)
        })
        .unwrap();
    let to = point(from.x + px(240.0), from.y);
    cx.update_window(handle.into(), |_, window, cx| {
        window.drag(from, to, cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        assert!(view.loop_selection, "拖动不应关闭循环");
        assert!(!view.loop_sync_pending, "松手应应用一次新区间");
        assert_eq!(
            view.export_range,
            Some((0, 10 * u64::from(view.project.sample_rate)))
        );
    });
}

#[gpui_kit::test]
fn keyboard_nudges_export_range_edges_without_crossing_bounds(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_view(cx);
    let handle = handle.into();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| {
            let mut meta = TrackMeta::placeholder(Path::new("mix.wav"));
            meta.duration = Some(Duration::from_secs(30));
            view.add_track_from_meta(&meta, window, cx);
            view.set_view_mode(ViewMode::Timeline, window, cx);
            let rate = u64::from(view.project.sample_rate);
            view.export_range = Some((rate, 2 * rate));
        });
        window.render_frame(cx);
    })
    .unwrap();

    // 普通右方向键不改变选区；两个组合键分别移动起点和终点 10 ms。
    cx.simulate_keystrokes(handle, "right alt-right alt-shift-right");
    cx.update(|app| {
        let view = view.read(app);
        let rate = u64::from(view.project.sample_rate);
        let step = rate / 100;
        assert_eq!(view.export_range, Some((rate + step, 2 * rate + step)));
    });

    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |view, cx| {
            let rate = u64::from(view.project.sample_rate);
            view.export_range = Some((0, rate));
            view.nudge_export_range(false, -1, cx);
            assert_eq!(view.export_range, Some((0, rate)), "起点不能越过 0");

            view.nudge_export_range(true, -1000, cx);
            assert_eq!(view.export_range, Some((0, 1)), "两端至少保留一帧");

            let length = view.project.length();
            view.nudge_export_range(true, 10_000, cx);
            assert_eq!(view.export_range, Some((0, length)), "终点不能越界");

            view.export_range = None;
            view.nudge_export_range(false, 1, cx);
            assert_eq!(view.export_range, None, "没有选区时不应凭空创建");
        });
    })
    .unwrap();
}
