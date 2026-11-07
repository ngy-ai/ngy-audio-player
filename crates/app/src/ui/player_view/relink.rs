//! 素材被移走之后：先提示缺了哪些，再让用户指一个目录把它们找回来。
//!
//! 匹配规则在内核里（`ngy_daw::project::relink`）：按文件名、大小写不敏感、
//! 同名多个一律不猜。这里只管提示、选目录、压撤销和同步引擎。

use std::path::Path;
use std::time::Instant;

use gpui_kit::*;

use ngy_daw::project;

use super::view::PlayerView;

impl PlayerView {
    /// 打开工程 / 恢复副本之后调一次：有多少素材是缺的。
    ///
    /// 缺素材不该拦住打开：片段留在工程里（离线状态），用户还有机会指回去。
    pub(super) fn notice_missing_sources(&mut self, cx: &mut Context<Self>) {
        let missing = project::missing_sources(&self.project);
        if missing.is_empty() {
            return;
        }
        let first = missing[0]
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| missing[0].display().to_string());
        let more = if missing.len() > 1 {
            format!(" 等 {} 个", missing.len())
        } else {
            String::new()
        };
        self.daw_notice = Some((
            format!("素材缺失：{first}{more}找不到（可用「文件 → 重新定位素材…」指回去）"),
            Instant::now(),
        ));
        cx.notify();
    }

    /// 选一个目录，把缺失素材按文件名找回来。
    pub(super) fn relink_sources_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        if project::missing_sources(&self.project).is_empty() {
            self.edit_notice("没有缺失的素材", cx);
            return;
        }
        self.dialog_open = Some("重新定位素材");
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("选择素材所在的文件夹")
                        .pick_folder()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                let Some(dir) = picked else {
                    return;
                };
                this.apply_relink(&dir, window, cx);
            });
        })
        .detach();
    }

    /// 把 `dir` 下的素材按文件名指回工程，并在提示里说清还剩什么没解决。
    ///
    /// 先在一份副本上跑：只有真的改动了才压撤销、动工程，避免用户点错目录也留一步空撤销。
    pub(crate) fn apply_relink(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let mut candidate = self.project.clone();
        let report = project::relink(&mut candidate, dir);
        if report.relinked > 0 {
            self.push_undo();
            self.project = candidate;
            self.sync_project();
            self.sync_track_sliders(window, cx);
        }

        let mut text = if report.relinked > 0 {
            format!("已重新定位 {} 个片段", report.relinked)
        } else {
            "没有找到能匹配的素材".to_string()
        };
        if !report.ambiguous.is_empty() {
            text.push_str(&format!(
                "；{} 个同名文件需要手动指定：{}",
                report.ambiguous.len(),
                report.ambiguous.join("、")
            ));
        }
        if !report.unresolved.is_empty() {
            text.push_str(&format!(
                "；仍有 {} 个素材不在这个目录里",
                report.unresolved.len()
            ));
        }
        if report.is_complete() && report.relinked > 0 {
            // 重定位只是改了工程里的路径，要不要存盘由用户决定。
            text.push_str("（记得保存工程）");
        }
        self.edit_notice(text, cx);
    }
}
