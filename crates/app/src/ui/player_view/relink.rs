//! 素材被移走之后：先提示缺了哪些，再让用户指一个目录把它们找回来。
//!
//! 匹配规则在内核里（`ngy_daw::project::relink`）：按文件名、大小写不敏感、
//! 同名多个一律不猜。这里只管提示、选目录、压撤销和同步引擎。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;

use ngy_daw::project;

use super::view::PlayerView;

mod picker;

use picker::RelinkPicker;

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
                // 有同名冲突才接着弹逐项挑选；直接调 apply_relink 的测试窗口
                // 不带 Root，不该被对话框拖住。
                this.open_relink_picker(&dir, window, cx);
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

    /// 同名冲突时弹面板，按文件名逐项列出候选。
    ///
    /// 不用原生文件框挨个问：候选已经在扫描目录里了，直接摊开比让用户再去
    /// 翻一遍目录清楚。没选全时 `on_ok` 返回 false，对话框不会关。
    pub(super) fn open_relink_picker(
        &mut self,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open.is_some() {
            return;
        }
        let groups = project::ambiguous_candidates(&self.project, root);
        if groups.is_empty() {
            return;
        }
        self.dialog_open = Some("逐项指定同名素材");
        let view = cx.entity().downgrade();
        let panel = cx.new(|_| RelinkPicker::new(groups));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(false)
                .title("同名素材逐项指定")
                .description("目录里有多个同名文件：请为每个名字挑一个，没挑完不会应用。")
                .ok_text("应用")
                .cancel_text("取消")
                .child(panel.clone())
                .on_ok({
                    let panel = panel.clone();
                    let view = view.clone();
                    move |_, window, cx| {
                        // 单独一个块结束 `read` 的不可变借用，后面才能再可变借用 cx。
                        let picked = {
                            let state = panel.read(cx);
                            match state.choices() {
                                Some(picked) => picked,
                                None => return false,
                            }
                        };
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.dialog_open = None;
                                this.apply_relink_choices(&picked, window, cx);
                            });
                        }
                        true
                    }
                })
                .on_cancel({
                    let view = view.clone();
                    move |_, _, cx| {
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, _| this.dialog_open = None);
                        }
                        true
                    }
                })
        });
    }

    /// 按面板里挑好的结果改写工程。
    pub(crate) fn apply_relink_choices(
        &mut self,
        choices: &BTreeMap<String, PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut candidate = self.project.clone();
        let changed = project::apply_relink_choices(&mut candidate, choices);
        if changed > 0 {
            self.push_undo();
            self.project = candidate;
            self.sync_project();
            self.sync_track_sliders(window, cx);
            self.edit_notice(
                format!("已按逐项指定重新定位 {changed} 个片段（记得保存工程）"),
                cx,
            );
        } else {
            self.edit_notice("选中的文件都不可用了，没有片段被改动", cx);
        }
    }
}
