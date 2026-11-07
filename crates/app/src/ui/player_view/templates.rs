//! 工程模板：把当前工程的结构存下来，以后一键新建同类工程。
//!
//! 模板就是「去掉片段与素材引用的工程文件」，存在配置目录的 `templates/` 下；
//! 新建出来的工程还没有工程路径，第一次保存时由用户决定存到哪儿。

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::*;

use ngy_daw::project::{self, Project};

use super::settings::library_path;
use super::view::PlayerView;

/// 模板目录：配置目录下的 `templates/`。
pub(super) fn template_dir() -> Option<PathBuf> {
    Some(library_path()?.with_file_name("templates"))
}

/// 把一份工程剥成模板写进 `dir`，返回落地路径。`stamp` 是 Unix 秒，测试里传固定值。
pub(super) fn write_template(project: &Project, dir: &Path, stamp: u64) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .map_err(|error| anyhow::anyhow!("建不了模板目录 {}：{error}", dir.display()))?;
    let path = dir.join(format!("template-{stamp}.ngyproj"));
    project::save(&project::template_of(project), &path)?;
    Ok(path)
}

impl PlayerView {
    /// 「文件 → 保存为模板…」：当前工程的结构存成模板，不含任何片段。
    pub(super) fn save_as_template(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = template_dir() else {
            self.edit_notice("找不到配置目录，没法存模板", cx);
            return;
        };
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|span| span.as_secs())
            .unwrap_or(0);
        match write_template(&self.project, &dir, stamp) {
            Ok(path) => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.edit_notice(
                    format!(
                        "已存模板 {name}（{} 条轨，不含片段）",
                        self.project.tracks.len()
                    ),
                    cx,
                );
            }
            Err(error) => {
                self.daw_notice = Some((format!("存模板失败：{error:#}"), Instant::now()));
                cx.notify();
            }
        }
    }

    /// 「文件 → 从模板新建…」：选一个模板文件，装成还没保存的新工程。
    pub(super) fn new_from_template_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("从模板新建");
        let start_dir = template_dir();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("选择工程模板")
                        .add_filter("声波模板", &["ngyproj"]);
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
                this.new_from_template(&path, window, cx);
            });
        })
        .detach();
    }

    /// 模板装成新工程：**不**继承模板文件的路径，否则第一次「保存」会覆盖模板本身。
    pub(crate) fn new_from_template(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let template = match project::load(path) {
            Ok(template) => template,
            Err(error) => {
                self.daw_notice = Some((format!("模板打不开：{error:#}"), Instant::now()));
                cx.notify();
                return;
            }
        };
        let name = template.name.clone();
        self.adopt_project(template, None, window, cx);
        self.edit_notice(
            format!(
                "已从模板新建「{name}」：{} 条轨，保存时另存为工程",
                self.project.tracks.len()
            ),
            cx,
        );
    }
}
