//! 工程快照：写入 / 列目录 / 只留最近几份 / 恢复。
//!
//! 恢复是「装进当前工程」而不是换工程文件：工程路径不动，内容标为未保存。
//! 损坏的快照只影响这一次恢复，不能把当前工程弄坏。

use std::path::PathBuf;

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::{self, Clip, Project};

use super::super::snapshots::{list_snapshots, prune_snapshots, write_snapshot};
use super::super::timeline::ViewMode;
use super::harness::window_with_view;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-app-snap-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn project_with_tracks(names: &[&str]) -> Project {
    let mut project = Project::new("快照", 48_000);
    for name in names {
        project.add_track(*name);
    }
    project
}

#[test]
fn snapshots_are_listed_newest_first_and_pruned_to_the_newest() {
    let dir = temp_dir("prune");
    let project = project_with_tracks(&["人声"]);

    for stamp in [100, 200, 300, 400] {
        write_snapshot(&project, &dir, stamp).expect("写快照");
    }
    let listed = list_snapshots(&dir);
    assert_eq!(listed.len(), 4);
    assert!(
        listed[0].to_string_lossy().contains("snapshot-400"),
        "最新的一份排最前：{:?}",
        listed[0]
    );

    let removed = prune_snapshots(&dir, 2);
    assert_eq!(removed, 2, "只保留最近两份");
    let kept = list_snapshots(&dir);
    assert_eq!(kept.len(), 2);
    assert!(kept[0].to_string_lossy().contains("snapshot-400"));
    assert!(kept[1].to_string_lossy().contains("snapshot-300"));
}

#[test]
fn only_project_files_count_as_snapshots() {
    let dir = temp_dir("filter");
    let project = project_with_tracks(&["人声"]);
    write_snapshot(&project, &dir, 100).expect("写快照");
    std::fs::write(dir.join("readme.txt"), b"notes").expect("写杂项文件");

    assert_eq!(list_snapshots(&dir).len(), 1, "别的文件不算快照");
    assert_eq!(prune_snapshots(&dir, 1), 0, "没有超额就一份都不删");
}

#[gpui_kit::test]
fn restoring_a_snapshot_replaces_the_content_but_keeps_the_project_path(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let dir = temp_dir("restore");
    let snapshot_path = {
        let mut snapshot = Project::new("旧版本", 48_000);
        snapshot.add_track("人声");
        snapshot.add_track("吉他");
        write_snapshot(&snapshot, &dir, 900).expect("写快照")
    };
    let project_path = dir.join("song.ngyproj");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Player;
            this.project_path = Some(project_path.clone());
            this.push_undo();
            this.undo.push(this.project.clone());

            this.restore_snapshot(&snapshot_path, window, cx);

            assert_eq!(this.project.tracks.len(), 2, "内容来自快照");
            assert_eq!(
                this.project_path,
                Some(project_path.clone()),
                "恢复快照不该换掉工程文件路径"
            );
            assert!(
                this.undo.is_empty(),
                "换工程要清撤销：{:?}",
                this.undo.len()
            );
            assert!(this.project_dirty, "恢复出来的内容还没保存");
            let (text, _) = this.daw_notice.clone().expect("要提示");
            assert!(text.contains("恢复"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn a_broken_snapshot_leaves_the_current_project_alone(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let dir = temp_dir("broken");
    let broken = dir.join("snapshot-1.ngyproj");
    std::fs::write(&broken, b"{ not a project }").expect("写坏文件");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Player;
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new("a.wav".into(), 0, 48_000))
                .expect("轨还在");

            this.restore_snapshot(&broken, window, cx);

            assert_eq!(this.project.tracks.len(), 1);
            assert_eq!(this.project.tracks[0].clips.len(), 1, "当前工程不能被弄坏");
            let (text, _) = this.daw_notice.clone().expect("要提示");
            assert!(text.contains("打不开"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");
}

#[test]
fn a_written_snapshot_can_be_read_back() {
    let dir = temp_dir("readback");
    let mut project = Project::new("快照", 48_000);
    let track = project.add_track("人声");
    project
        .add_clip(track, Clip::new("a.wav".into(), 0, 48_000))
        .expect("轨还在");

    let path = write_snapshot(&project, &dir, 42).expect("写快照");
    let loaded = project::load(&path).expect("快照要能打开");
    assert_eq!(loaded.tracks.len(), 1);
    assert_eq!(loaded.tracks[0].clips.len(), 1);
}
