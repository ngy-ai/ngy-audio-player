//! 收集素材：复制到 `<工程名>.assets/`，内存里仍然拿绝对路径。
//!
//! 复制与回滚规则在 `crates/daw/tests/assets.rs` 里验过；这里验界面这一侧：
//! 没保存过工程时别乱动、后台跑完 / 取消之后工程与提示各自是什么样。

use std::path::{Path, PathBuf};

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::Clip;

use super::super::asset_pool::AssetPool;
use super::super::timeline::ViewMode;
use super::harness::window_with_view;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-app-collect-{}-{tag}", std::process::id()));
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
fn collecting_without_a_saved_project_asks_to_save_first(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            assert!(this.project_path.is_none(), "测试里不该有工程路径");
            this.collect_sources(window, cx);

            let (text, _) = this.daw_notice.clone().expect("要提示");
            assert!(text.contains("先"), "提示不对：{text}");
            assert!(this.undo.is_empty(), "什么都没做就别留撤销步骤");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn collecting_copies_material_and_keeps_absolute_paths_in_memory(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let root = temp_dir("collect");
    let project_path = root.join("song.ngyproj");
    let material = root.join("外景/vox.wav");
    touch(&material);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.project_path = Some(project_path.clone());
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(material.clone(), 0, 48_000))
                .expect("轨还在");
            this.collect_sources(window, cx);
        })
    })
    .expect("窗口没跑起来");
    cx.run_until_parked();

    let copy = cx.update(|app| {
        let this = view.read(app);
        let (text, _) = this.daw_notice.clone().expect("要提示");
        assert!(text.contains("已收集 1 个素材"), "提示不对：{text}");
        assert_eq!(this.undo.len(), 1, "一次收集压一步撤销");
        assert!(this.collect_job.is_none(), "跑完要把任务状态清掉");
        this.project.tracks[0].clips[0].source.clone()
    });

    let expected = root.join("song.assets/vox.wav");
    assert!(expected.is_file(), "副本要落地：{}", expected.display());
    assert!(copy.is_absolute(), "内存里要留绝对路径：{copy:?}");
    assert_eq!(copy, expected, "路径要指到副本");
    assert!(material.is_file(), "源文件不能被搬走");
}

/// 收集完，素材池看到的就是收集后的样子：一条素材、标着「已收集」、没有孤儿。
///
/// 这条把「收集」与「素材池」两头接上：池是从 `Clip.source` 现算的，
/// 收集把路径指到副本之后，池就该跟着认出来。
#[gpui_kit::test]
fn the_pool_mirrors_what_collect_wrote(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let root = temp_dir("pool");
    let project_path = root.join("song.ngyproj");
    let material = root.join("外景/vox.wav");
    touch(&material);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.project_path = Some(project_path.clone());
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(material.clone(), 0, 48_000))
                .expect("轨还在");
            this.collect_sources(window, cx);
        })
    })
    .expect("窗口没跑起来");
    cx.run_until_parked();

    cx.update(|app| {
        let this = view.read(app);
        let pool = AssetPool::from_project(&this.project, this.project_path.as_deref());
        assert_eq!(pool.entries().len(), 1, "收集后仍是一条素材");
        assert_eq!(pool.entries()[0].clips, 1);
        assert_eq!(pool.entries()[0].tracks, 1);
        assert!(pool.entries()[0].collected, "副本落在素材目录里");
        assert!(pool.entries()[0].bytes.is_some(), "副本真实存在");
        assert!(pool.unused().is_empty(), "刚收集完不该有孤儿");
    });
}

#[gpui_kit::test]
fn collecting_again_says_there_is_nothing_to_do(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let root = temp_dir("again");
    let project_path = root.join("song.ngyproj");
    let material = root.join("外景/vox.wav");
    touch(&material);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.project_path = Some(project_path.clone());
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(material.clone(), 0, 48_000))
                .expect("轨还在");
            this.collect_sources(window, cx);
        })
    })
    .expect("窗口没跑起来");
    cx.run_until_parked();
    let undo_after_first = cx.update(|app| view.read(app).undo.len());

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.collect_sources(window, cx))
    })
    .expect("窗口没跑起来");
    cx.run_until_parked();

    cx.update(|app| {
        let this = view.read(app);
        let (text, _) = this.daw_notice.clone().expect("要提示");
        assert!(text.contains("已经都在"), "提示不对：{text}");
        assert_eq!(this.undo.len(), undo_after_first, "重复点击不该再压撤销");
    });
}

#[gpui_kit::test]
fn cancelling_a_collect_leaves_no_half_copied_files(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let root = temp_dir("cancel");
    let project_path = root.join("song.ngyproj");
    let a = root.join("src/a.wav");
    let b = root.join("src/b.wav");
    touch(&a);
    touch(&b);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.project_path = Some(project_path.clone());
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new(a.clone(), 0, 48_000))
                .expect("轨还在");
            this.project
                .add_clip(track, Clip::new(b.clone(), 100, 48_000))
                .expect("轨还在");
            this.collect_sources(window, cx);
            // 后台任务还没跑起来就取消：内核第一个素材前就该收手。
            this.cancel_collect(cx);
        })
    })
    .expect("窗口没跑起来");
    cx.run_until_parked();

    cx.update(|app| {
        let this = view.read(app);
        let (text, _) = this.daw_notice.clone().expect("要提示");
        assert!(text.contains("已取消"), "提示不对：{text}");
        assert!(this.collect_job.is_none(), "取消后任务要清掉");
        assert!(this.undo.is_empty(), "取消不该压撤销");
    });
    assert!(!root.join("song.assets/a.wav").exists(), "不该留下半份文件");
    assert!(!root.join("song.assets/b.wav").exists(), "不该留下半份文件");
}
