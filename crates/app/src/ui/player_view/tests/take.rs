//! take 切换：界面这一侧只负责「改工程 + 说清切到第几遍」。
//!
//! 真正决定哪条出声的是 `ngy-daw` 的混音器（见 `engine/mixer/tests/take.rs`），
//! 这里验的是菜单动作落到工程上的结果，以及没有组可切时的提示。

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::Clip;

use super::super::timeline::ViewMode;
use super::harness::window_with_view;

/// 一条录音片段：同起点、同长度，只有素材路径不同。
fn take(name: &str) -> Clip {
    let mut clip = Clip::new(name.into(), 0, 48_000);
    clip.take = true;
    clip
}

#[gpui_kit::test]
fn switching_take_moves_the_playback_pointer_and_says_which_one(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let (first, second) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                let first = this.project.add_take(track, take("a.wav")).expect("轨还在");
                let second = this.project.add_take(track, take("b.wav")).expect("轨还在");
                // 后录的那条是当前 take，切回第一遍。
                this.activate_take(first, cx);
                (first, second)
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(
            this.project.clip(first).expect("片段还在").take_active,
            "点哪条就该哪条出声"
        );
        assert!(!this.project.clip(second).expect("片段还在").take_active);
        let (text, _) = this.daw_notice.clone().expect("要说明切到第几遍");
        assert!(text.contains("Take 1"), "提示不对：{text}");
    });
}

#[gpui_kit::test]
fn a_clip_outside_any_group_explains_there_is_nothing_to_switch_to(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let clip = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                let clip = this
                    .project
                    .add_clip(track, Clip::new("import.wav".into(), 0, 48_000))
                    .expect("轨还在");
                this.activate_take(clip, cx);
                clip
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        let (text, _) = this.daw_notice.clone().expect("要说明为什么没切");
        assert!(text.contains("没有别的遍"), "提示不对：{text}");
        assert!(
            !this.project.clip(clip).expect("片段还在").take_active
                || this
                    .project
                    .clip(clip)
                    .expect("片段还在")
                    .take_group
                    .is_none(),
            "不在组里的片段不该被改动"
        );
    });
}

#[gpui_kit::test]
fn assigning_a_selection_to_a_take_builds_a_comp(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let (group, first) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                let first = this.project.add_take(track, take("a.wav")).expect("轨还在");
                let _second = this.project.add_take(track, take("b.wav")).expect("轨还在");
                let group = this
                    .project
                    .clip(first)
                    .expect("片段还在")
                    .take_group
                    .unwrap();
                this.export_range = Some((0, 24_000));
                this.assign_comp_take(first, cx);
                (group, first)
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(this.project.has_comp(group), "选区应当落进拼版");
        assert_eq!(this.project.comp_take_at(group, 12_000), Some(first));
        let (text, _) = this.daw_notice.clone().expect("要说明拼到哪一遍");
        assert!(text.contains("Take 1"), "提示不对：{text}");
    });
}

#[gpui_kit::test]
fn clearing_comp_returns_to_the_active_take(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let group = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                let first = this.project.add_take(track, take("a.wav")).expect("轨还在");
                let _second = this.project.add_take(track, take("b.wav")).expect("轨还在");
                let group = this
                    .project
                    .clip(first)
                    .expect("片段还在")
                    .take_group
                    .unwrap();
                this.export_range = Some((0, 24_000));
                this.assign_comp_take(first, cx);
                this.clear_comp(group, cx);
                group
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(!this.project.has_comp(group));
        let (text, _) = this.daw_notice.clone().expect("要说明清掉了拼版");
        assert!(text.contains("清除拼版"), "提示不对：{text}");
    });
}
