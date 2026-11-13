//! 工程快照与模板的浏览面板：把「在一堆时间戳文件名里猜」换成一份能看、能选、能删的列表。
//!
//! 快照与模板在磁盘上是同一种东西（都是 `.ngyproj`），区别只在目录与用途，所以
//! 共用一套面板：标题、确认文案与确认后的动作按种类切换。文件名仍是零填充的
//! 时间戳（排序与清理都靠它），但面板里显示的是工程自己的名字、轨道数、大小与
//! 本地时间——那几个数字都在工程文件里，不必让用户记文件名。
//!
//! 删除走两下：第一下把按钮改成「确认删除」，第二下才真删。快照删掉没法撤销，
//! 误点一次就少一份，代价比多点一次高。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_daw::project;

use super::snapshots::{list_snapshots, snapshot_dir};
use super::templates::template_dir;
use super::view::PlayerView;

/// 面板里的一个条目。
pub(super) struct HistoryEntry {
    pub(super) path: PathBuf,
    /// 文件名里的 Unix 秒。解析不出来时退回文件的修改时间。
    pub(super) stamp: u64,
    /// 工程自己的名字（存在文件里），打不开时是一句说明。
    pub(super) name: String,
    pub(super) tracks: usize,
    pub(super) bytes: u64,
    /// 读不出来（文件坏了 / 不是工程）。仍然列出来，好让用户把它删掉。
    pub(super) broken: bool,
}

/// 面板的种类：决定扫哪个目录、标题怎么写、确认后做什么。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryKind {
    Snapshot,
    Template,
}

impl HistoryKind {
    fn dir(self) -> Option<PathBuf> {
        match self {
            Self::Snapshot => snapshot_dir(),
            Self::Template => template_dir(),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Snapshot => "工程快照",
            Self::Template => "工程模板",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Snapshot => "选中一份恢复到现在打开的工程；恢复出来的内容标为未保存。",
            Self::Template => "选中一份模板新建工程；模板本身不会被覆盖。",
        }
    }

    fn ok_text(self) -> &'static str {
        match self {
            Self::Snapshot => "恢复",
            Self::Template => "新建",
        }
    }

    fn empty(self) -> &'static str {
        match self {
            Self::Snapshot => "还没有快照：用「文件 → 留一份快照」存一份。",
            Self::Template => "还没有模板：用「文件 → 保存为模板…」存一份。",
        }
    }
}

/// 扫一遍目录，最新的在前。
///
/// 每个文件都会真的解一次：面板要显示工程名字与轨道数，那两个数字只在文件里。
/// 快照不带音频，解一份是毫秒级的事，调用方还把它放在后台线程上。
pub(super) fn scan(dir: &Path) -> Vec<HistoryEntry> {
    let mut entries: Vec<HistoryEntry> = list_snapshots(dir).into_iter().map(entry_for).collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.stamp));
    entries
}

fn entry_for(path: PathBuf) -> HistoryEntry {
    let stamp = stamp_of(&path).unwrap_or(0);
    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    match project::load(&path) {
        Ok(project) => HistoryEntry {
            path,
            stamp,
            name: project.name,
            tracks: project.tracks.len(),
            bytes,
            broken: false,
        },
        Err(_) => HistoryEntry {
            path,
            stamp,
            name: "打不开的工程".into(),
            tracks: 0,
            bytes,
            broken: true,
        },
    }
}

/// 文件名里的时间戳（`snapshot-1700000000.ngyproj`）；解析不出来就用修改时间。
fn stamp_of(path: &Path) -> Option<u64> {
    let digits = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.rsplit('-').next());
    if let Some(stamp) = digits.and_then(|digits| digits.parse::<u64>().ok()) {
        return Some(stamp);
    }
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|span| span.as_secs())
}

/// 本地时间「11-13 18:54」。文件名里的秒是 UTC，换算成本地时区才对得上用户的表。
fn time_label(stamp: u64) -> String {
    let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(stamp);
    let local: chrono::DateTime<chrono::Local> = time.into();
    local.format("%m-%d %H:%M").to_string()
}

fn size_label(bytes: u64) -> String {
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

/// 列表本身。选中一格，点确认才生效；删除在行内做，与选择互不影响。
pub(super) struct ProjectHistory {
    kind: HistoryKind,
    dir: PathBuf,
    entries: Vec<HistoryEntry>,
    selected: Option<usize>,
    /// 已经点过一次「删除」的行：再点一次才真删。
    pending: Option<usize>,
    /// 删除失败的原因，贴在列表下面。
    error: Option<String>,
}

impl ProjectHistory {
    pub(super) fn new(kind: HistoryKind, dir: PathBuf, entries: Vec<HistoryEntry>) -> Self {
        Self {
            kind,
            dir,
            entries,
            selected: None,
            pending: None,
            error: None,
        }
    }

    /// 选中的那一份。没选时调用方不关框——「没选就点确定」不该等于随机恢复一份。
    pub(super) fn chosen(&self) -> Option<PathBuf> {
        let index = self.selected?;
        self.entries.get(index).map(|entry| entry.path.clone())
    }

    fn select(&mut self, index: usize) {
        self.selected = Some(index);
    }

    /// 点「删除」：第一下只是改成确认状态，第二下真删。
    fn delete_clicked(&mut self, index: usize) {
        if self.pending != Some(index) {
            self.pending = Some(index);
            self.error = None;
            return;
        }
        self.pending = None;
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        match std::fs::remove_file(&entry.path) {
            Ok(()) => {
                self.entries.remove(index);
                // 选中项跟着移位：删掉的是它本身或它前面的那一份时，别让选中飘走。
                self.selected = match self.selected {
                    Some(selected) if selected == index => None,
                    Some(selected) if selected > index => Some(selected - 1),
                    other => other,
                };
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("删不掉 {}：{error}", entry.path.display()));
            }
        }
    }
}

impl Render for ProjectHistory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .child(format!("位置：{}", self.dir.display())),
            )
            .when(self.entries.is_empty(), |this| {
                this.child(div().text_sm().child(self.kind.empty()))
            })
            .children(self.entries.iter().enumerate().map(|(index, entry)| {
                let selected = self.selected == Some(index);
                let pending = self.pending == Some(index);
                let detail = if entry.broken {
                    format!("读不出来 · {}", size_label(entry.bytes))
                } else {
                    format!(
                        "{} 条轨 · {} · {}",
                        entry.tracks,
                        size_label(entry.bytes),
                        time_label(entry.stamp)
                    )
                };
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new(format!("history-pick-{index}"))
                            .small()
                            .label(entry.name.clone())
                            .when(selected, |button| {
                                button.with_variant(ButtonVariant::Primary)
                            })
                            .when(!selected, |button| button.outline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select(index);
                                cx.notify();
                            })),
                    )
                    .child(div().text_xs().child(detail))
                    .child(
                        Button::new(format!("history-delete-{index}"))
                            .small()
                            .outline()
                            .label(if pending { "确认删除" } else { "删除" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_clicked(index);
                                cx.notify();
                            })),
                    )
            }))
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_xs().child(error))
            })
    }
}

impl PlayerView {
    /// 打开快照 / 模板面板：盘上扫一遍再摊开，扫描放后台线程。
    pub(super) fn open_project_history(
        &mut self,
        kind: HistoryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open.is_some() {
            return;
        }
        let Some(dir) = kind.dir() else {
            self.edit_notice("找不到配置目录，没法读工程历史", cx);
            return;
        };
        self.dialog_open = Some(kind.title());
        let scan_dir = dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move { scan(&scan_dir) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_project_history(kind, dir, entries, window, cx);
            });
        })
        .detach();
    }

    fn show_project_history(
        &mut self,
        kind: HistoryKind,
        dir: PathBuf,
        entries: Vec<HistoryEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        let panel = cx.new(|_| ProjectHistory::new(kind, dir, entries));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(false)
                .title(kind.title())
                .description(kind.description())
                .ok_text(kind.ok_text())
                .cancel_text("关闭")
                .child(panel.clone())
                .on_ok({
                    let panel = panel.clone();
                    let view = view.clone();
                    move |_, window, cx| {
                        // 单独一个块结束 `read` 的不可变借用，后面才能再可变借用 cx。
                        let chosen = panel.read(cx).chosen();
                        let Some(path) = chosen else {
                            // 没选就不关框：让用户看清楚自己点的是哪一份。
                            return false;
                        };
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.dialog_open = None;
                                match kind {
                                    HistoryKind::Snapshot => {
                                        this.restore_snapshot(&path, window, cx)
                                    }
                                    HistoryKind::Template => {
                                        this.new_from_template(&path, window, cx)
                                    }
                                }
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
}

#[cfg(test)]
mod tests;
