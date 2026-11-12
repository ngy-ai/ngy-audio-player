//! 歌单的增删改与切换，以及「外部打开」这张临时歌单。

use std::time::Instant;

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::*;
use gpui_kit::*;

use super::queue::Playlist;
use super::view::PlayerView;

/// 「外部打开」歌单的名字：系统 / 命令行交进来的文件先落在这里。
/// 它不写盘、不许改名 —— 见 `CONTEXT.md` 里「外部打开」词条。
pub(super) const EXTERNAL_LIST: &str = "外部打开";

impl PlayerView {
    /// 新建一张歌单。名字来自命名对话框，留空时退回「歌单 N」。
    pub(super) fn create_playlist(&mut self, name: String, cx: &mut Context<Self>) {
        let id = self.next_playlist_id;
        self.next_playlist_id += 1;
        let name = name.trim();
        let name = if name.is_empty() {
            format!("歌单 {id}")
        } else {
            name.to_string()
        };
        self.playlists.push(Playlist::new(id, name.clone(), false));
        self.active = self.playlists.len() - 1;
        self.notice = Some((format!("已新建「{name}」"), Instant::now()));
        self.sync_queue();
        self.save_library();
        cx.notify();
    }

    /// 下一张新歌单的默认名字。用户不填也不会撞出一个同名歌单。
    pub(super) fn default_playlist_name(&self) -> String {
        format!("歌单 {}", self.next_playlist_id)
    }

    pub(super) fn rename_playlist(&mut self, id: u64, name: String, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let Some(list) = self.playlists.iter_mut().find(|list| list.id == id) else {
            return;
        };
        list.name = name.to_string();
        self.notice = Some((format!("已重命名为「{name}」"), Instant::now()));
        self.save_library();
        cx.notify();
    }

    /// 右键菜单「添加到歌单 / 移动到歌单」的去处。
    ///
    /// 排除当前歌单（原地挪动没有意义）和「外部打开」：那张表退出即丢，
    /// 往里加歌等于把曲目扔进一个会被扔掉的地方。
    pub(super) fn other_playlists(&self) -> Vec<(u64, String)> {
        let current = self.playlists.get(self.active).map(|list| list.id);
        self.playlists
            .iter()
            .filter(|list| !list.transient && Some(list.id) != current)
            .map(|list| (list.id, list.name.clone()))
            .collect()
    }

    pub(super) fn switch_playlist(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.playlists.len() {
            return;
        }
        // 点歌单就是要看它的曲目：正在播放面板开着也先收起来。
        self.now_playing_open = false;
        if index == self.active {
            cx.notify();
            return;
        }
        self.active = index;
        self.notice = None;
        self.sync_queue();
        self.save_library();
        cx.notify();
    }

    /// 删除一张歌单：至少保留一张；删掉正在看的那个就落到相邻的歌单。
    /// 播放不因此中断——正在响的曲目哪怕来自被删的歌单，也会一直播完。
    pub(super) fn remove_playlist(&mut self, index: usize, cx: &mut Context<Self>) {
        // 「外部打开」不算歌单：判断「能不能删」时要把它排除。
        let persistent = self.playlists.iter().filter(|list| !list.transient).count();
        if persistent <= 1 || index >= self.playlists.len() || self.playlists[index].transient {
            return;
        }
        self.playlists.remove(index);
        if index == self.active {
            self.active = index.min(self.playlists.len() - 1);
        } else if index < self.active {
            self.active -= 1;
        }
        self.sync_queue();
        self.save_library();
        cx.notify();
    }

    /// 删列表不可逆，先问一句。真正删除在确认按钮的回调里。
    pub(super) fn confirm_remove_playlist(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playlists.len() <= 1 {
            return;
        }
        let Some(playlist) = self.playlists.get(index) else {
            return;
        };
        let id = playlist.id;
        let name = playlist.name.clone();
        let count = playlist.tracks.len();
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(true)
                .title("删除歌单")
                .description(format!(
                    "确定删除「{name}」吗？歌单里的 {count} 首曲目只会从歌单移除，磁盘上的文件不会被删除。"
                ))
                .ok_text("删除")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("取消")
                .on_ok({
                    let view = view.clone();
                    // 确认之前列表可能已经变了，按 id 找回真正要删的那一张。
                    move |_, _, cx| {
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                if let Some(index) =
                                    this.playlists.iter().position(|list| list.id == id)
                                {
                                    this.remove_playlist(index, cx);
                                }
                            });
                        }
                        true
                    }
                })
        });
    }

    /// 准备好「外部打开」歌单：已经存在就切过去，没有就插到歌单栏最前面。
    ///
    /// 不清空内容：每次交进来的文件都接在已有记录后面，之前打开过的要留着。
    pub(super) fn ensure_external_list(&mut self) {
        if let Some(index) = self.playlists.iter().position(|list| list.transient) {
            self.active = index;
        } else {
            let id = self.next_playlist_id;
            self.next_playlist_id += 1;
            self.playlists
                .insert(0, Playlist::new(id, EXTERNAL_LIST.into(), true));
            self.active = 0;
        }
        // 外部文件进来就要看曲目，正在播放面板先收起来。
        self.now_playing_open = false;
        // 切了列表就得重算可见行，否则渲染还会拿上一张表的行号取曲目。
        self.sync_queue();
    }

    /// 系统 / 命令行交进来的文件：接在「外部打开」末尾，并立刻播新来的第一首。
    pub(super) fn open_external(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_external_list();
        self.add_paths(paths, true, window, cx);
    }

    /// 关掉「外部打开」：只清内容，磁盘上的文件一个都不动。
    pub(super) fn clear_external_list(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.playlists.iter().position(|list| list.transient) else {
            return;
        };
        self.playlists.remove(index);
        if index < self.active {
            self.active -= 1;
        }
        if self.active >= self.playlists.len() {
            self.active = self.playlists.len().saturating_sub(1);
        }
        self.sync_queue();
        cx.notify();
    }
}
