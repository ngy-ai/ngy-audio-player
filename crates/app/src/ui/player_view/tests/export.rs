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
        // 默认 24 px/秒：从第 2 像素拖到第 242 像素，就是 0.08 – 10.08 秒。
        let from = point(ruler.origin.x + px(2.0), ruler.center().y);
        let to = point(ruler.origin.x + px(242.0), ruler.center().y);
        window.drag(from, to, cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|app| {
        let view = view.read(app);
        let (start, end) = view.export_range.expect("拖动之后应当有选区");
        let rate = f64::from(view.project.sample_rate);
        let seconds = |frames: u64| frames as f64 / rate;
        assert!(
            (seconds(start) - 0.08).abs() < 0.1,
            "起点应当是 0.08 秒左右，实际 {}",
            seconds(start)
        );
        assert!(
            (seconds(end) - 10.08).abs() < 0.2,
            "终点应当是 10.08 秒左右，实际 {}",
            seconds(end)
        );
    });
}
