//! 面板的纯逻辑：汇总、大小标签、两下删除。渲染不在这里测。

use std::path::{Path, PathBuf};

use ngy_daw::project::AssetEntry;

use super::{AssetPool, size_label};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-app-assets-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn entry(path: &Path, clips: usize, tracks: usize, bytes: Option<u64>) -> AssetEntry {
    AssetEntry {
        path: path.to_path_buf(),
        clips,
        tracks,
        bytes,
        collected: true,
    }
}

#[test]
fn the_summary_counts_references_and_missing_files() {
    let dir = temp_dir("summary");
    let a = dir.join("a.wav");
    let b = dir.join("b.wav");
    let panel = AssetPool::new(
        Some(dir.clone()),
        vec![entry(&a, 3, 2, Some(2048)), entry(&b, 1, 1, None)],
        Vec::new(),
    );

    assert_eq!(panel.summary(), "共 2 个素材 · 引用 4 处 · 1 个文件不在");
    assert_eq!(panel.unused_count(), 0);
}

#[test]
fn deleting_takes_two_clicks_and_removes_the_file() {
    let dir = temp_dir("delete");
    let orphan = dir.join("没人要.wav");
    std::fs::write(&orphan, b"x").expect("写占位文件");
    let mut panel = AssetPool::new(
        Some(dir.clone()),
        Vec::new(),
        vec![(orphan.clone(), Some(1))],
    );

    panel.delete_clicked(0);
    assert!(orphan.is_file(), "第一下只是确认，文件还在");
    assert_eq!(panel.pending, Some(0));

    panel.delete_clicked(0);
    assert!(!orphan.exists(), "第二下才真删");
    assert_eq!(panel.unused_count(), 0);
    assert!(panel.error.is_none());
}

#[test]
fn a_failed_delete_keeps_the_row_and_reports_why() {
    let dir = temp_dir("failed");
    // 文件已经不在了：删除失败时那一行要留着，否则用户以为清掉了。
    let mut panel = AssetPool::new(
        Some(dir.clone()),
        Vec::new(),
        vec![(dir.join("不存在.wav"), None)],
    );

    panel.delete_clicked(0);
    panel.delete_clicked(0);

    assert_eq!(panel.unused_count(), 1, "失败的行不能消失");
    assert!(
        panel
            .error
            .as_deref()
            .is_some_and(|text| text.contains("删不掉"))
    );
}

#[test]
fn sizes_are_readable() {
    assert_eq!(size_label(Some(512)), "512 B");
    assert_eq!(size_label(Some(4096)), "4 KB");
    assert_eq!(size_label(Some(3 * 1024 * 1024)), "3.0 MB");
    assert_eq!(size_label(None), "文件不在");
}
