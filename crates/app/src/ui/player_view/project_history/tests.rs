//! 面板的纯逻辑：扫描、标签、选中与两下删除。渲染本身不在这里测。
//!
//! 这里不 `use super::*`：父模块的 `gpui_kit::*` 会把 `test` 之类的同名宏带进来，
//! 和内置的 `#[test]` 打架。

use std::path::{Path, PathBuf};

use ngy_daw::project::{self, Project};

use super::{HistoryKind, ProjectHistory, scan, size_label, time_label};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-app-history-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn write(dir: &Path, stamp: u64, name: &str, tracks: &[&str]) -> PathBuf {
    let mut project = Project::new(name, 48_000);
    for track in tracks {
        project.add_track(*track);
    }
    let path = dir.join(format!("snapshot-{stamp}.ngyproj"));
    project::save(&project, &path).expect("写工程");
    path
}

#[test]
fn scan_lists_newest_first_with_the_project_name_and_track_count() {
    let dir = temp_dir("scan");
    write(&dir, 100, "旧版本", &["人声"]);
    write(&dir, 300, "新版本", &["人声", "吉他", "鼓"]);

    let entries = scan(&dir);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "新版本", "最新的排最前");
    assert_eq!(entries[0].tracks, 3);
    assert_eq!(entries[0].stamp, 300);
    assert!(!entries[0].broken);
    assert!(entries[0].bytes > 0);
    assert_eq!(entries[1].name, "旧版本");
}

#[test]
fn a_broken_file_is_listed_so_it_can_be_deleted() {
    let dir = temp_dir("broken");
    let broken = dir.join("snapshot-7.ngyproj");
    std::fs::write(&broken, b"{ not a project }").expect("写坏文件");

    let entries = scan(&dir);
    assert_eq!(entries.len(), 1, "打不开的文件也要露出来，否则删不掉");
    assert!(entries[0].broken);
    assert_eq!(entries[0].name, "打不开的工程");
    assert_eq!(entries[0].stamp, 7);
}

#[test]
fn deleting_takes_two_clicks_and_removes_the_file() {
    let dir = temp_dir("delete");
    let path = write(&dir, 100, "旧版本", &["人声"]);
    let kind = HistoryKind::Snapshot;
    let mut panel = ProjectHistory::new(kind, dir.clone(), scan(&dir));

    panel.delete_clicked(0);
    assert!(path.is_file(), "第一下只是确认，文件还在");
    assert_eq!(panel.pending, Some(0));

    panel.delete_clicked(0);
    assert!(!path.is_file(), "第二下才真删");
    assert!(panel.entries.is_empty());
    assert!(panel.error.is_none());
}

#[test]
fn deleting_a_row_above_the_selection_moves_the_selection_up() {
    let dir = temp_dir("reselect");
    let kept = write(&dir, 100, "旧版本", &["人声"]);
    write(&dir, 200, "新版本", &["吉他"]);
    let mut panel = ProjectHistory::new(HistoryKind::Snapshot, dir.clone(), scan(&dir));

    // 列表最新的在前：下标 1 是旧的那份，删掉下标 0 之后它应当被顶到 0。
    panel.select(1);
    panel.delete_clicked(0);
    panel.delete_clicked(0);

    assert_eq!(panel.entries.len(), 1);
    assert_eq!(panel.chosen(), Some(kept), "选中项跟着往前挪一格");
}

#[test]
fn nothing_is_chosen_until_a_row_is_picked() {
    let dir = temp_dir("chosen");
    write(&dir, 100, "旧版本", &["人声"]);
    let mut panel = ProjectHistory::new(HistoryKind::Snapshot, dir.clone(), scan(&dir));

    assert!(panel.chosen().is_none(), "没选就不该放行");
    panel.select(0);
    assert!(panel.chosen().is_some());
}

#[test]
fn labels_are_human_readable() {
    assert_eq!(size_label(512), "512 B");
    assert_eq!(size_label(4096), "4 KB");
    assert_eq!(size_label(3 * 1024 * 1024), "3.0 MB");
    // 时间按本地时区显示成「月-日 时:分」，不出现原始秒数。
    let label = time_label(1_700_000_000);
    assert_eq!(label.len(), 11, "标签应当是 MM-DD HH:MM：{label}");
    assert!(label.contains('-') && label.contains(':'));
}
