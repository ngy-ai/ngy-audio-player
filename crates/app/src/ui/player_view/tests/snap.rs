//! 零交叉吸附的界面回归：未加载时降级，加载后成为最低优先级候选。
//!
//! 解码扫描本身在 `crates/daw/src/snap_crossings.rs` 里用真实 WAV 验，
//! 这里走的是「缓存里的帧 → `snap_frame` 真的吸过去」这一段。

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::Clip;
use ngy_daw::snap::SnapTarget;

use super::super::timeline::{FadeEdge, ViewMode};
use super::harness::window_with_view;

const RATE: u64 = 48_000;

#[gpui_kit::test]
fn zero_crossings_snap_only_after_the_cache_is_loaded(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, _| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            let clip = this
                .project
                .add_clip(track, Clip::new("a.wav".into(), 0, RATE * 2))
                .expect("轨还在");
            // 0.52 秒附近：离 0 秒和 1 秒都超过 8 像素阈值（16_000 帧），
            // 排除掉片段自身后没有别的候选，零交叉是唯一可能被吸到的点。
            let crossing = RATE / 2 + 1_234;
            let raw = crossing + 500;

            assert_eq!(
                this.snap_frame(raw, Some(clip), false).target,
                None,
                "还没扫描完就该降级，不吸任何东西"
            );

            let key = ("a.wav".into(), this.project.sample_rate);
            this.snap_crossings
                .apply(vec![(key, Ok(vec![crossing]))], &this.project);
            let result = this.snap_frame(raw, Some(clip), false);
            assert_eq!(result.target, Some(SnapTarget::ZeroCrossing));
            assert_eq!(result.position, crossing, "要正好落在过零帧上");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn a_marker_still_wins_over_a_zero_crossing(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, _| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            let clip = this
                .project
                .add_clip(track, Clip::new("b.wav".into(), 0, RATE * 2))
                .expect("轨还在");

            let crossing = RATE / 2 + 1_234;
            let marker = crossing + 300; // 比零交叉更近
            this.project.add_marker(marker, "副歌");
            let key = ("b.wav".into(), this.project.sample_rate);
            this.snap_crossings
                .apply(vec![(key, Ok(vec![crossing]))], &this.project);

            let result = this.snap_frame(marker + 200, Some(clip), false);
            assert_eq!(
                result.target,
                Some(SnapTarget::Marker),
                "标记的优先级高于零交叉，哪怕零交叉也够得着"
            );
            assert_eq!(result.position, marker);
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn a_fade_handle_snaps_with_the_same_context_as_a_clip(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.timeline_snap = true;
            let track = this.project.add_track("人声");
            let clip = this
                .project
                .add_clip(track, Clip::new("fade.wav".into(), 0, RATE * 2))
                .expect("轨还在");

            // 标记落点比 10 ms 网格细：吸到的值要是原样保留，才能证明网格没再挪它。
            let marker = 50_000;
            assert_ne!(marker % 480, 0);
            this.project.add_marker(marker, "副歌");
            let zoom = this.timeline_zoom;
            let x = marker as f32 / RATE as f32 * zoom - 0.5;

            this.drop_fade(clip, FadeEdge::In, x, false, cx);
            assert_eq!(
                this.project.clip(clip).map(|clip| clip.fade_in),
                Some(marker),
                "淡化把手要吸到标记，且长度不能被 10 ms 网格改掉"
            );

            // 按住 Shift 细调：落点原样，不吸附也不网格化。
            this.drop_fade(clip, FadeEdge::In, x, true, cx);
            assert_eq!(
                this.project.clip(clip).map(|clip| clip.fade_in),
                Some(49_000),
                "细调应保留落点本身"
            );

            // 没有目标可吸时退回 10 ms 网格，长度不带没意义的零头。
            // 34 像素 = 1.4167 秒，离最近的整秒（1 秒 / 2 秒）都超过 8 像素阈值。
            this.project.markers.clear();
            this.drop_fade(clip, FadeEdge::In, 34.0, false, cx);
            let loose = this.project.clip(clip).map(|clip| clip.fade_in).unwrap();
            assert_eq!(loose % 480, 0, "没吸到的长度要对齐 10 ms 网格：{loose}");
            assert!(
                loose.abs_diff(68_000) < 480,
                "网格化不能把长度挪太远：{loose}"
            );
        })
    })
    .expect("窗口没跑起来");
}
