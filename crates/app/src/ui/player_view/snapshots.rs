//! 工程快照：手动留一份只读副本，随时能回去。
//!
//! 快照放在配置目录的 `snapshots/` 下，文件名带时间戳，只保留最近
//! [`KEEP_SNAPSHOTS`] 份。它和自动保存的 `recovery.ngyproj` 是两条独立的线：
//! 清理快照不会碰到恢复副本，反过来也一样。

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::*;

use ngy_daw::project::{self, Project};

use super::settings::library_path;
use super::view::PlayerView;

/// 保留最近多少份快照。再多就是拿磁盘当垃圾桶了。
pub const KEEP_SNAPSHOTS: usize = 20;

/// 快照目录：配置目录下的 `snapshots/`。
pub(super) fn snapshot_dir() -> Option<PathBuf> {
    Some(library_path()?.with_file_name("snapshots"))
}

/// 写一份快照，返回落地路径。`stamp` 是 Unix 秒，测试里传固定值。
pub(super) fn write_snapshot(project: &Project, dir: &Path, stamp: u64) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .map_err(|error| anyhow::anyhow!("建不了快照目录 {}：{error}", dir.display()))?;
    let path = dir.join(format!("snapshot-{stamp}.ngyproj"));
    project::save(project, &path)?;
    Ok(path)
}

/// 目录里的快照，最新的在前。只认 `.ngyproj`，别的文件一概不管。
pub(super) fn list_snapshots(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "ngyproj"))
        .collect();
    // 名字里就是零填充的时间戳，倒序即最新在前。
    files.sort();
    files.reverse();
    files
}

/// 只保留最近 `keep` 份，返回删掉几份。
pub(super) fn prune_snapshots(dir: &Path, keep: usize) -> usize {
    let files = list_snapshots(dir);
    let mut removed = 0;
    for path in files.iter().skip(keep) {
        if std::fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 打开快照失败时用这个：损坏的快照只影响这一次恢复，不能挡住普通工程打开。
fn load_snapshot(path: &Path) -> anyhow::Result<Project> {
    project::load(path)
}

impl PlayerView {
    /// 「文件 → 留一份快照」。当前工程原样保存，不动工程路径、不压撤销。
    pub(super) fn save_snapshot(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = snapshot_dir() else {
            self.edit_notice("找不到配置目录，没法存快照", cx);
            return;
        };
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|span| span.as_secs())
            .unwrap_or(0);
        let result = write_snapshot(&self.project, &dir, stamp).map(|path| {
            let removed = prune_snapshots(&dir, KEEP_SNAPSHOTS);
            (path, removed)
        });
        match result {
            Ok((path, removed)) => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut text = format!("已留快照 {name}（只保留最近 {KEEP_SNAPSHOTS} 份）");
                if removed > 0 {
                    text.push_str(&format!("，清掉 {removed} 份旧的"));
                }
                self.edit_notice(text, cx);
            }
            Err(error) => {
                self.daw_notice = Some((format!("存快照失败：{error:#}"), Instant::now()));
                cx.notify();
            }
        }
    }

    /// 选一个快照文件恢复。损坏 / 不是工程文件时只提示，不动当前工程。
    pub(super) fn restore_snapshot_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("恢复快照");
        let start_dir = snapshot_dir();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("选择要恢复的快照")
                        .add_filter("声波工程", &["ngyproj"]);
                    if let Some(dir) = start_dir.filter(|dir| dir.is_dir()) {
                        dialog = dialog.set_directory(dir);
                    }
                    dialog.pick_file()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                let Some(path) = picked else {
                    return;
                };
                this.restore_snapshot(&path, window, cx);
            });
        })
        .detach();
    }

    /// 把快照内容装进当前工程。快照只是「另一个工程文件」，工程路径保持不动，
    /// 恢复出来的内容标记为未保存——用户还有机会反悔。
    pub(crate) fn restore_snapshot(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = match load_snapshot(path) {
            Ok(project) => project,
            Err(error) => {
                self.daw_notice = Some((format!("快照打不开：{error:#}"), Instant::now()));
                cx.notify();
                return;
            }
        };

        // 工程路径保持不动：恢复快照不等于换工程文件，用户还得自己决定存到哪儿。
        let keep_path = self.project_path.clone();
        self.adopt_project(snapshot, keep_path, window, cx);
        self.notice_missing_sources(cx);
        self.notice_missing_plugins(cx);
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.edit_notice(format!("已从 {name} 恢复（尚未保存）"), cx);
    }
}
