//! 片段上的淡化预览：遮罩只盖在淡化区，宽度跟着淡化长度走。
//!
//! 遮罩的形状（多边形）由 `timeline::fade` 的纯函数单测覆盖；这里验的是它真的被画在
//! 片段上、位置与尺寸对得上，以及换曲线不会把几何改掉（形状只在 canvas 里变）。

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::Clip;

use super::super::timeline::ViewMode;
use super::harness::window_with_view;

/// 造一条两秒片段，淡入 1 秒、淡出 0.5 秒。
fn setup(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::WindowHandle<super::harness::Harness>,
    gpui_kit::Entity<super::super::view::PlayerView>,
    u64,
) {
    let (handle, view) = window_with_view(cx);
    let clip_id = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let rate = u64::from(this.project.sample_rate);
                let track = this.project.add_track("人声");
                let id = this
                    .project
                    .add_clip(track, Clip::new("a.wav".into(), 0, rate * 2))
                    .expect("轨还在");
                let clip = this.project.clip_mut(id).unwrap();
                clip.fade_in = rate;
                clip.fade_out = rate / 2;
                cx.notify();
                id
            })
        })
        .expect("窗口没跑起来");
    (handle, view, clip_id)
}

#[gpui_kit::test]
fn masks_sit_inside_the_fade_areas(cx: &mut TestAppContext) {
    let (handle, view, clip_id) = setup(cx);
    let zoom = cx.update(|app| view.read(app).timeline_zoom);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);

        let clip = window.find(format!("daw-clip:{clip_id}")).bounds();
        let fade_in = window
            .try_find(format!("daw-fade-in-mask:{clip_id}"))
            .expect("淡入没有遮罩")
            .bounds();
        let fade_out = window
            .try_find(format!("daw-fade-out-mask:{clip_id}"))
            .expect("淡出没有遮罩")
            .bounds();

        // 1 秒淡入 / 0.5 秒淡出，缩放 24 px/s。
        assert!(
            (f32::from(fade_in.size.width) - zoom).abs() < 1.0,
            "淡入遮罩宽度应是 {zoom}px：{:?}",
            fade_in.size
        );
        assert!(
            (f32::from(fade_out.size.width) - zoom / 2.0).abs() < 1.0,
            "淡出遮罩宽度应是 {}px：{:?}",
            zoom / 2.0,
            fade_out.size
        );
        // 遮罩贴着片段两端，且高度撑满片段。片段有 1px 边框，绝对定位从边框内侧起算，
        // 所以这里留 2px 余量。
        assert!((f32::from(fade_in.origin.x) - f32::from(clip.origin.x)).abs() <= 2.0);
        let out_right = f32::from(fade_out.origin.x) + f32::from(fade_out.size.width);
        let clip_right = f32::from(clip.origin.x) + f32::from(clip.size.width);
        assert!(
            (out_right - clip_right).abs() <= 2.0,
            "淡出没贴住右端：{out_right} / {clip_right}"
        );
        assert!((f32::from(fade_in.size.height) - f32::from(clip.size.height)).abs() <= 2.0);
        // 遮罩不能把整条片段盖住，否则看不清素材。
        assert!(f32::from(fade_in.size.width) < f32::from(clip.size.width));
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn a_clip_without_fades_has_no_mask(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let clip_id = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                let id = this
                    .project
                    .add_clip(track, Clip::new("a.wav".into(), 0, 48_000))
                    .expect("轨还在");
                cx.notify();
                id
            })
        })
        .expect("窗口没跑起来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("daw-fade-in-mask:{clip_id}"))
                .is_none()
        );
        assert!(
            window
                .try_find(format!("daw-fade-out-mask:{clip_id}"))
                .is_none()
        );
    })
    .expect("窗口没跑起来");
}

/// 换曲线只改 canvas 里的形状，遮罩相对片段的几何保持不变。
///
/// 比较的是相对片段的位置：换曲线会弹一条提示，提示条会把整条时间线往下推，
/// 绝对坐标因此会变，但那和遮罩本身无关。
#[gpui_kit::test]
fn switching_the_curve_keeps_the_mask_geometry(cx: &mut TestAppContext) {
    let (handle, view, clip_id) = setup(cx);
    let relative = |window: &mut gpui_kit::Window| {
        let clip = window.find(format!("daw-clip:{clip_id}")).bounds();
        let mask = window.find(format!("daw-fade-in-mask:{clip_id}")).bounds();
        (
            f32::from(mask.origin.x) - f32::from(clip.origin.x),
            f32::from(mask.origin.y) - f32::from(clip.origin.y),
            f32::from(mask.size.width),
            f32::from(mask.size.height),
        )
    };
    let before = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
            relative(window)
        })
        .expect("窗口没跑起来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.cycle_fade_curve(clip_id, cx));
        window.render_frame(cx);
        let after = relative(window);
        assert!(
            (before.0 - after.0).abs() < 0.5 && (before.1 - after.1).abs() < 0.5,
            "换曲线不该挪动遮罩：{before:?} / {after:?}"
        );
        assert!(
            (before.2 - after.2).abs() < 0.5 && (before.3 - after.3).abs() < 0.5,
            "换曲线不该改变遮罩尺寸：{before:?} / {after:?}"
        );
    })
    .expect("窗口没跑起来");

    // 曲线本身确实换了：提示里写着新名字。
    cx.update(|app| {
        let (text, _) = view.read(app).daw_notice.clone().expect("换曲线要给提示");
        assert!(text.contains("等功率"), "提示没写新曲线：{text}");
    });
}
