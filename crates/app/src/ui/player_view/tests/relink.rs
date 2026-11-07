//! 素材缺失提示与重定位：界面这一侧只负责提示、压撤销、同步引擎。
//!
//! 匹配规则本身在 `crates/daw/tests/relink.rs` 里验；这里验的是「用户点完之后」
//! 工程和提示各自变成什么样。

use std::path::{Path, PathBuf};

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::Clip;

use super::super::timeline::ViewMode;
use super::harness::window_with_view;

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
