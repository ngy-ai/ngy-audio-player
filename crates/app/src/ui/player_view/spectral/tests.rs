//! 频谱面板的测试：坐标换算、刻度、布局与笔刷。
//!
//! 布局用例必须有窗口才跑得起来；没有窗口环境的检查（解码、重建）在
//! `ngy-audio-engine` 那边。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

// `use gpui_kit::*` 把 gpui 的 `test` 属性带进来，会遮住 std 的 `#[test]`。
use core::prelude::v1::test;

use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::spectral::{Grid, SpectralConfig, Spectrogram};

use super::render::{clock, tick_step};
use super::{SpectralPanel, Tool, View};

struct Harness {
    panel: Entity<SpectralPanel>,
}

/// 建一个只装频谱面板的窗口，跑两帧让画布量到尺寸、位图出图。
fn open_panel(cx: &mut TestAppContext) -> Entity<SpectralPanel> {
    let track = Arc::new(TrackMeta::placeholder(Path::new("in-memory.wav")));
    let slot: Rc<RefCell<Option<Entity<SpectralPanel>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |_, cx| {
            let panel = cx.new(|cx| SpectralPanel::new(WeakEntity::new_invalid(), track, cx));
            panel.update(cx, |panel, _| panel.adopt(synthetic(4.0)));
            *slot.borrow_mut() = Some(panel.clone());
            Harness { panel }
        })
    };

    // 第一帧量尺寸，第二帧按尺寸出图。
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    })
    .unwrap();

    slot.borrow().clone().expect("面板建出来了")
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.panel.clone()
    }
}

/// 一张手工频谱图：中间有一条亮线，够看清布局与笔刷落点。
fn synthetic(duration: f64) -> Spectrogram {
    let grid = Grid::new(48_000, SpectralConfig::STANDARD, 400);
    let bins = grid.bins();
    let mut level = vec![8u8; grid.frames * bins];
    for frame in 0..grid.frames {
        for bin in 100..104 {
            level[frame * bins + bin] = 220;
        }
    }
    Spectrogram::from_levels(grid, duration, level)
}

#[test]
fn view_round_trips_time_and_frequency() {
    let view = View {
        start: 2.0,
        span: 8.0,
        width: 800.0,
        height: 400.0,
        min_hz: 24.0,
        max_hz: 20_000.0,
    };
    // 横轴：像素 ↔ 秒。
    assert!((view.time_at(0.0) - 2.0).abs() < 1e-9);
    assert!((view.time_at(400.0) - 6.0).abs() < 1e-9);
    assert!((view.x_of(6.0) - 400.0).abs() < 1e-3);

    // 纵轴：对数频率，越往上越高，而且是可逆的。
    for hz in [50.0f32, 440.0, 2_000.0, 12_000.0] {
        let y = view.y_of(hz);
        assert!((view.hz_at(y) - hz).abs() < hz * 0.01, "{hz} 换算不回来");
    }
    assert!(view.y_of(1_000.0) > view.y_of(10_000.0), "高频应该在上方");
}

#[test]
fn octaves_take_equal_screen_height() {
    let view = View {
        start: 0.0,
        span: 1.0,
        width: 100.0,
        height: 600.0,
        min_hz: 100.0,
        max_hz: 25_600.0,
    };
    let first = view.y_of(200.0) - view.y_of(400.0);
    let second = view.y_of(3_200.0) - view.y_of(6_400.0);
    assert!((first - second).abs() < 0.5, "八度在屏幕上应该等宽");
}

#[test]
fn tick_step_prefers_round_numbers() {
    assert_eq!(tick_step(0.3), 0.5);
    assert_eq!(tick_step(1.4), 2.0);
    assert_eq!(tick_step(7.0), 10.0);
    assert_eq!(tick_step(999.0), 300.0);
}

#[test]
fn clock_keeps_one_decimal() {
    assert_eq!(clock(0.0), "0:00.0");
    assert_eq!(clock(61.25), "1:01.2");
    assert_eq!(clock(-3.0), "0:00.0");
}

#[gpui_kit::test]
fn panel_lays_out_and_the_brush_paints(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let panel = open_panel(cx);

    let (origin_x, origin_y, width, height) = cx.update(|app| panel.read(app).bounds.get());
    assert!(
        width > 1.0 && height > 1.0,
        "画布没有排版：{width}×{height}"
    );
    assert!(
        cx.update(|app| panel.read(app).image.is_some()),
        "频谱位图没有生成"
    );

    // 在正中间按一下：应当涂到蒙版，并且落在可见范围内。
    let point = point(px(origin_x + width * 0.5), px(origin_y + height * 0.35));
    cx.update(|app| {
        panel.update(app, |panel, cx| panel.press(point, cx));
    });

    let mask = cx.update(|app| {
        let panel = panel.read(app);
        assert!(!panel.mask.is_empty(), "按下之后蒙版仍然是空的");
        panel.mask.bounds()
    });
    let bounds = mask.expect("蒙版有范围");
    assert!(bounds.frame_start < bounds.frame_end);
    assert!(bounds.bin_start < bounds.bin_end);
}

#[test]
fn harmonic_comb_is_evenly_spaced_from_the_fundamental() {
    let grid = Grid::new(48_000, SpectralConfig::STANDARD, 400);
    let view = View {
        start: 0.0,
        span: 4.0,
        width: 800.0,
        height: 400.0,
        min_hz: 24.0,
        max_hz: 20_000.0,
    };

    let bins = super::input::harmonic_bins(200.0, &grid, &view);
    assert!(bins.len() > 50, "200 Hz 应该能拉出近百根");
    assert!(
        (bins[0] - grid.bin_at(200.0)).abs() < 0.01,
        "第一根不是基频"
    );

    // 相邻两根的间隔恒定，且等于一个 f0 的宽度。
    let step = bins[1] - bins[0];
    for pair in bins.windows(3) {
        assert!(
            ((pair[2] - pair[1]) - (pair[1] - pair[0])).abs() < 0.05,
            "谐波间距不均匀"
        );
    }
    assert!((step - (grid.bin_at(400.0) - grid.bin_at(200.0))).abs() < 0.05);

    // 点在外面就是空集，不会画出半根梳子。
    assert!(super::input::harmonic_bins(1.0, &grid, &view).is_empty());
    assert!(super::input::harmonic_bins(30_000.0, &grid, &view).is_empty());
}

#[gpui_kit::test]
fn harmonic_tool_paints_a_whole_comb(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let panel = open_panel(cx);
    let (origin_x, origin_y, width, height) = cx.update(|app| panel.read(app).bounds.get());
    let grid = cx.update(|app| panel.read(app).grid().copied()).unwrap();
    let view = cx.update(|app| panel.read(app).view());

    cx.update(|app| panel.update(app, |panel, cx| panel.set_tool(Tool::Harmonic, cx)));
    // 点在 1 kHz 那条线上。
    let y = origin_y + view.y_of(1_000.0).clamp(1.0, height - 1.0);
    let at = point(px(origin_x + width * 0.5), px(y));
    cx.update(|app| panel.update(app, |panel, cx| panel.press(at, cx)));

    let (mask, bounds) = cx.update(|app| {
        let panel = panel.read(app);
        (panel.mask.clone(), panel.mask.bounds())
    });
    let bounds = bounds.expect("谐波梳应该涂到东西");
    let frame = (bounds.frame_start + bounds.frame_end) / 2;
    for hz in [1_000.0f32, 2_000.0, 4_000.0] {
        let bin = grid.bin_at(hz).round() as usize;
        assert!(mask.coverage(frame, bin) > 0.2, "{hz} Hz 那根没涂到");
    }
    // 单点笔刷盖不到 8 kHz；能盖到就说明画的是整簇谐波。
    assert!(
        bounds.bin_end > grid.bin_at(8_000.0) as usize,
        "梳子没有铺开：只到 {}",
        bounds.bin_end
    );

    // 一笔梳子只占一步撤销。
    cx.update(|app| panel.update(app, |panel, cx| panel.undo(cx)));
    assert!(cx.update(|app| panel.read(app).mask.is_empty()));
}

#[gpui_kit::test]
fn undo_and_redo_walk_the_same_stack(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let panel = open_panel(cx);
    let (origin_x, origin_y, width, height) = cx.update(|app| panel.read(app).bounds.get());
    let at = point(px(origin_x + width * 0.5), px(origin_y + height * 0.35));

    cx.update(|app| panel.update(app, |panel, cx| panel.press(at, cx)));
    assert!(!cx.update(|app| panel.read(app).mask.is_empty()));

    // 撤销一笔：蒙版回到空，重做栈里有了东西。
    cx.update(|app| panel.update(app, |panel, cx| panel.undo(cx)));
    assert!(
        cx.update(|app| panel.read(app).mask.is_empty()),
        "撤销没回退"
    );
    assert!(
        cx.update(|app| !panel.read(app).redo.is_empty()),
        "重做栈是空的"
    );

    // 重做：蒙版回来。
    cx.update(|app| panel.update(app, |panel, cx| panel.redo(cx)));
    assert!(
        cx.update(|app| !panel.read(app).mask.is_empty()),
        "重做没恢复"
    );
    assert!(cx.update(|app| panel.read(app).redo.is_empty()));

    // 撤销之后再涂一笔：旧的「下一步」作废，不能重做出一个分叉的状态。
    cx.update(|app| panel.update(app, |panel, cx| panel.undo(cx)));
    cx.update(|app| panel.update(app, |panel, cx| panel.press(at, cx)));
    assert!(
        cx.update(|app| panel.read(app).redo.is_empty()),
        "新操作之后重做栈应该清空"
    );

    // 清空涂鸦也是一步，能撤回来。
    cx.update(|app| panel.update(app, |panel, cx| panel.clear_mask(cx)));
    assert!(cx.update(|app| panel.read(app).mask.is_empty()));
    cx.update(|app| panel.update(app, |panel, cx| panel.undo(cx)));
    assert!(
        cx.update(|app| !panel.read(app).mask.is_empty()),
        "清空这一步撤不回来"
    );
}

#[gpui_kit::test]
fn rect_tool_paints_one_box_and_undoes_in_one_step(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let panel = open_panel(cx);
    let (origin_x, origin_y, width, height) = cx.update(|app| panel.read(app).bounds.get());

    cx.update(|app| panel.update(app, |panel, cx| panel.set_tool(Tool::Rect, cx)));
    let from = point(px(origin_x + width * 0.25), px(origin_y + height * 0.3));
    let to = point(px(origin_x + width * 0.6), px(origin_y + height * 0.55));
    cx.update(|app| {
        panel.update(app, |panel, cx| {
            panel.press(from, cx);
            panel.drag(to, true, cx);
            panel.release(cx);
        });
    });

    let bounds = cx
        .update(|app| panel.read(app).mask.bounds())
        .expect("框选之后蒙版应该非空");
    // 横向 0.25→0.6 是整段 0.35 × 视口跨度，换算成帧应该占大半个视口。
    let view = cx.update(|app| panel.read(app).view());
    let grid = cx.update(|app| panel.read(app).grid().copied()).unwrap();
    let expected =
        (view.frame_at_x(width * 0.6, &grid) - view.frame_at_x(width * 0.25, &grid)).abs();
    let actual = bounds.frames() as f32;
    assert!(
        (actual - expected).abs() < expected * 0.25,
        "框的宽度不对：{actual} vs {expected}"
    );

    // 一次框选只占一步撤销，撤完回到空。
    cx.update(|app| panel.update(app, |panel, cx| panel.undo(cx)));
    assert!(
        cx.update(|app| panel.read(app).mask.is_empty()),
        "撤销一步没有清干净"
    );
}
