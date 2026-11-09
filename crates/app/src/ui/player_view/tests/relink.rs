//! 素材缺失提示与重定位：界面这一侧只负责提示、压撤销、同步引擎。
//!
//! 匹配规则本身在 `crates/daw/tests/relink.rs` 里验；这里验的是「用户点完之后」
//! 工程和提示各自变成什么样。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::Confirm;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AppContext, Entity, TestAppContext};

use ngy_daw::project::Clip;

use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::harness::{root_window, window_with_view};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-app-relink-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn touch(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("建父目录");
    }
    std::fs::write(path, b"fake").expect("写占位文件");
}

#[gpui_kit::test]
fn opening_a_project_with_missing_material_says_so(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let missing = std::env::temp_dir().join("ngy-app-relink-nowhere/vox.wav");

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(missing.clone(), 0, 48_000))
                .expect("轨还在");
            this.notice_missing_sources(cx);

            let (text, _) = this.daw_notice.clone().expect("要提示");
            assert!(text.contains("素材缺失"), "提示不对：{text}");
            assert!(text.contains("vox.wav"), "要说清是哪个文件：{text}");
            assert!(text.contains("重新定位素材"), "要指出入口：{text}");
            // 缺素材不该删片段：工程里该有什么还在什么。
            assert_eq!(this.project.tracks[0].clips.len(), 1);
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn relinking_rewrites_the_paths_and_leaves_one_undo_step(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let root = temp_dir("apply");
    let moved = root.join("素材/kick.wav");
    touch(&moved);
    let missing = root.join("搬家前/kick.wav");

    let (before_undo, source) = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                this.project
                    .add_clip(track, Clip::new(missing.clone(), 0, 48_000))
                    .expect("轨还在");

                this.apply_relink(&root, window, cx);

                let source = this.project.tracks[0].clips[0].source.clone();
                let (text, _) = this.daw_notice.clone().expect("要提示结果");
                assert!(text.contains("已重新定位 1 个片段"), "提示不对：{text}");
                (this.undo.len(), source)
            })
        })
        .expect("窗口没跑起来");

    assert_eq!(source, moved, "路径要指到磁盘上的真文件");
    assert_eq!(before_undo, 1, "一次重定位只压一步撤销");
}

#[gpui_kit::test]
fn a_click_on_the_wrong_folder_changes_nothing(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let root = temp_dir("wrong");
    // 目录里有两个同名文件：不猜，也不改工程。
    touch(&root.join("a/kick.wav"));
    touch(&root.join("b/kick.wav"));
    let missing = root.join("老位置/kick.wav");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(missing.clone(), 0, 48_000))
                .expect("轨还在");

            this.apply_relink(&root, window, cx);

            assert_eq!(
                this.project.tracks[0].clips[0].source, missing,
                "有歧义就不该动工程"
            );
            assert!(this.undo.is_empty(), "什么都没改就别留撤销步骤");
            let (text, _) = this.daw_notice.clone().expect("要提示结果");
            assert!(text.contains("同名"), "要说清是同名冲突：{text}");
            assert!(text.contains("kick.wav"), "要点名是哪个文件：{text}");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn applying_an_explicit_choice_rewrites_the_clip(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let root = temp_dir("explicit");
    let first = root.join("a/kick.wav");
    let second = root.join("b/kick.wav");
    touch(&first);
    touch(&second);
    let missing = root.join("old/kick.wav");

    let mut choices = BTreeMap::new();
    choices.insert("kick.wav".to_string(), second.clone());

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(missing.clone(), 0, 48_000))
                .expect("轨还在");
            this.apply_relink_choices(&choices, window, cx);

            assert_eq!(this.project.tracks[0].clips[0].source, second);
            assert_eq!(this.undo.len(), 1, "一次指定只压一步撤销");
            let (text, _) = this.daw_notice.clone().expect("要提示");
            assert!(text.contains("逐项指定"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn the_picker_lists_ambiguous_candidates_and_applies_the_chosen_one(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let root = temp_dir("picker");
    let first = root.join("a/kick.wav");
    let second = root.join("b/kick.wav");
    touch(&first);
    touch(&second);
    let missing = root.join("old/kick.wav");
    let first_label = "候选 1：a".to_string();
    let second_label = "候选 2：b".to_string();

    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = root_window(cx, slot.clone());
    let view = slot.borrow().clone().expect("视图没有建出来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(missing.clone(), 0, 48_000))
                .expect("轨还在");
            this.open_relink_picker(&root, window, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);

        assert!(window.try_find_by_label("应用").is_some(), "要有应用按钮");
        assert!(
            window.try_find_by_label(&first_label).is_some(),
            "候选 {first_label} 要列出来"
        );
        assert!(
            window.try_find_by_label(&second_label).is_some(),
            "候选 {second_label} 要列出来"
        );

        assert!(window.has_active_dialog(cx), "逐项挑选对话框要挂上");
        window.click("relink-pick-0-1", cx);
        window.render_frame(cx);
        window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
        window.render_frame(cx);
    })
    .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert_eq!(this.project.tracks[0].clips[0].source, second);
        assert_eq!(this.undo.len(), 1);
        assert!(this.dialog_open.is_none(), "确认后要放开对话框标志");
        let (text, _) = this.daw_notice.clone().expect("要提示");
        assert!(text.contains("逐项指定"), "提示不对：{text}");
    });
}
