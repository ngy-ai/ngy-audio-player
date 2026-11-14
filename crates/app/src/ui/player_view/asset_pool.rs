//! 素材池：工程引用了哪些文件、各被几处用着，以及素材目录里哪些文件已经没人引用。
//!
//! 「池」是从 `Clip.source` 现算的（`ngy_daw::project::pool`），工程文件里不存它：
//! 路径本来就是唯一真相，再存一份池就有两种真相，删片段时忘了同步就会漂。
//!
//! 这个面板只做两件事：报引用数、清掉素材目录里的孤儿文件。删除不进撤销栈——
//! 被清的文件工程里已经没人引用，工程内容没有变化。

use std::path::{Path, PathBuf};

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_daw::project::{self, AssetEntry};

use super::view::PlayerView;

/// 面板的纯数据 + 交互状态：删除在行内做，两下确认。
pub(super) struct AssetPool {
    /// 工程的素材目录；没保存过工程时是 `None`。
    dir: Option<PathBuf>,
    entries: Vec<AssetEntry>,
    /// 素材目录里没人引用的文件（路径 + 大小，读不到大小就是 `None`）。
    unused: Vec<(PathBuf, Option<u64>)>,
    /// 已经点过一次「删除」的那一行：再点一次才真删。
    pending: Option<usize>,
    error: Option<String>,
}

impl AssetPool {
    pub(super) fn new(
        dir: Option<PathBuf>,
        entries: Vec<AssetEntry>,
        unused: Vec<(PathBuf, Option<u64>)>,
    ) -> Self {
        Self {
            dir,
            entries,
            unused,
            pending: None,
            error: None,
        }
    }

    /// 从工程现算一份面板数据。
    ///
    /// `project_path` 为 `None`（还没保存过工程）时不知道素材目录在哪儿，
    /// 也就没有可清理的东西。
    pub(super) fn from_project(project: &project::Project, project_path: Option<&Path>) -> Self {
        let entries = project::pool(project, project_path);
        let dir = project_path.map(project::assets_dir);
        let unused = project_path
            .map(|path| project::unreferenced(project, path))
            .unwrap_or_default()
            .into_iter()
            .map(|path| {
                let bytes = std::fs::metadata(&path).ok().map(|meta| meta.len());
                (path, bytes)
            })
            .collect();
        Self::new(dir, entries, unused)
    }

    /// 面板里那一列素材。测试要按引用数 / 收集状态逐项核对，生产代码直接读字段。
    #[cfg(test)]
    pub(super) fn entries(&self) -> &[AssetEntry] {
        &self.entries
    }

    /// 可清理的孤儿文件。同上，只为测试暴露。
    #[cfg(test)]
    pub(super) fn unused(&self) -> &[(PathBuf, Option<u64>)] {
        &self.unused
    }

    /// 汇总一句：几个文件、几处引用、能清几个。
    fn summary(&self) -> String {
        let clips: usize = self.entries.iter().map(|entry| entry.clips).sum();
        let missing = self
            .entries
            .iter()
            .filter(|entry| entry.bytes.is_none())
            .count();
        let mut text = format!("共 {} 个素材 · 引用 {clips} 处", self.entries.len());
        if missing > 0 {
            text.push_str(&format!(" · {missing} 个文件不在"));
        }
        text
    }

    fn unused_count(&self) -> usize {
        self.unused.len()
    }

    /// 点「删除」：第一下只是改成确认状态，第二下真删。
    fn delete_clicked(&mut self, index: usize) {
        if self.pending != Some(index) {
            self.pending = Some(index);
            self.error = None;
            return;
        }
        self.pending = None;
        let Some((path, _)) = self.unused.get(index) else {
            return;
        };
        match std::fs::remove_file(path) {
            Ok(()) => {
                self.unused.remove(index);
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("删不掉 {}：{error}", path.display()));
            }
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn size_label(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "文件不在".into();
    };
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{} KB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

impl Render for AssetPool {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        v_flex()
            .gap_2()
            .child(div().text_xs().child(self.summary()))
            .child(div().text_xs().text_color(muted).child(match &self.dir {
                Some(dir) => format!("素材目录：{}", dir.display()),
                None => "工程还没存到磁盘：收集 / 清理素材都要先保存工程".into(),
            }))
            .children(self.entries.iter().map(|entry| {
                let tag = if entry.bytes.is_none() {
                    "缺失".to_string()
                } else if entry.collected {
                    "已收集".to_string()
                } else {
                    String::new()
                };
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_sm().child(name_of(&entry.path)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("引用 {} 处 · {} 条轨", entry.clips, entry.tracks)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(size_label(entry.bytes)),
                    )
                    .when(!tag.is_empty(), |this| {
                        this.child(div().text_xs().child(tag))
                    })
            }))
            .when(self.entries.is_empty(), |this| {
                this.child(div().text_sm().child("工程里还没有引用任何素材"))
            })
            .when(self.unused_count() > 0, |this| {
                this.child(div().text_sm().child(format!(
                    "素材目录里没人引用的文件（{} 个）：",
                    self.unused_count()
                )))
            })
            .children(
                self.unused
                    .iter()
                    .enumerate()
                    .map(|(index, (path, bytes))| {
                        let pending = self.pending == Some(index);
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().text_sm().child(name_of(path)))
                            .child(div().text_xs().text_color(muted).child(size_label(*bytes)))
                            .child(
                                Button::new(format!("daw-asset-unused:{index}"))
                                    .small()
                                    .outline()
                                    .label(if pending { "确认删除" } else { "删除" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_clicked(index);
                                        cx.notify();
                                    })),
                            )
                    }),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_xs().child(error))
            })
    }
}

impl PlayerView {
    /// 「文件 → 素材池…」：盘上现算一遍，摊成列表。
    ///
    /// 只有每个素材一次 `metadata`，几十个文件的工程不值得为它开后台线程。
    pub(super) fn open_asset_pool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("素材池");
        let view = cx.entity().downgrade();
        let panel =
            cx.new(|_| AssetPool::from_project(&self.project, self.project_path.as_deref()));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(false)
                .title("素材池")
                .description("引用数从片段的路径现算；清理只动本工程素材目录里没人引用的文件。")
                .ok_text("关闭")
                .child(panel.clone())
                .on_ok({
                    let view = view.clone();
                    move |_, _, cx| {
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, _| this.dialog_open = None);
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
}

#[cfg(test)]
mod tests;
