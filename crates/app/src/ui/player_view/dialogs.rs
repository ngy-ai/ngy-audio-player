//! 命名对话框：新建歌单、给歌单改名。
//!
//! 走 `open_alert_dialog` 拿「确认后的值」。歌单内的搜索不走对话框，它是常驻在
//! 歌单头部的输入框（见 `render/song_list/head.rs`）。

use std::cell::Cell;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use super::view::PlayerView;

/// 命名对话框要做的事：新建一张歌单，还是给已有歌单改名。
#[derive(Clone, Copy)]
pub(super) enum NameTarget {
    New,
    Rename(u64),
}

impl PlayerView {
    /// 打开新建 / 重命名的输入对话框。
    pub(super) fn open_name_dialog(
        &mut self,
        target: NameTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, description, initial) = match target {
            NameTarget::New => (
                "新建歌单",
                "给新歌单起个名字，之后还能改。",
                self.default_playlist_name(),
            ),
            NameTarget::Rename(id) => {
                let Some(list) = self.playlists.iter().find(|list| list.id == id) else {
                    return;
                };
                ("重命名歌单", "歌单里的曲目不会变。", list.name.clone())
            }
        };

        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial)
                .placeholder("歌单名称")
        });
        // 这个 builder 可能被重复调用；聚焦只做一次，否则会把焦点从输入框抢走。
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                input.update(cx, |state, cx| {
                    // 预填的是「歌单 3」这种默认名，全选后直接输入就能替换。
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title(title)
                .description(description)
                .ok_text("保存")
                .cancel_text("取消")
                .child(Input::new(&input))
                .on_ok({
                    let input = input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let name = input.read(cx).value().trim().to_string();
                        let Some(view) = view.upgrade() else {
                            return true;
                        };
                        if name.is_empty() {
                            view.update(cx, |this, cx| {
                                this.notice = Some(("歌单名称不能为空".into(), Instant::now()));
                                cx.notify();
                            });
                            // 返回 false：对话框不关，用户可以接着改。
                            return false;
                        }
                        view.update(cx, |this, cx| this.apply_name(target, name, cx));
                        true
                    }
                })
        });
    }

    fn apply_name(&mut self, target: NameTarget, name: String, cx: &mut Context<Self>) {
        match target {
            NameTarget::New => self.create_playlist(name, cx),
            NameTarget::Rename(id) => self.rename_playlist(id, name, cx),
        }
    }
}
