//! 左侧歌单栏：切歌单、新建，改名 / 删除收进右键菜单。
//!
//! 一列到底，选中项高亮；曲目数贴在名字右边，省掉第二行文字。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::dialogs::NameTarget;
use super::super::menu::{MenuAction, menu_item};
use super::super::view::PlayerView;

impl PlayerView {
    pub(super) fn render_playlist_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let primary = theme.primary;

        // 「外部打开」不是歌单：它只能被清空，不能被改名、也不参与「至少留一张」的计数。
        let persistent_lists = self.playlists.iter().filter(|list| !list.transient).count();
        let mut rows = v_flex()
            .id("playlist-nav")
            .flex_1()
            .min_h_0()
            .gap_0p5()
            .px_2()
            .overflow_y_scroll();

        for (index, playlist) in self.playlists.iter().enumerate() {
            let selected = index == self.active;
            let transient = playlist.transient;
            let removable = transient || persistent_lists > 1;
            let count = playlist.tracks.len();
            let view = cx.entity().downgrade();
            rows = rows.child(
                h_flex()
                    .id(format!("playlist-tab:{index}"))
                    .test_support()
                    .h(px(34.0))
                    .px_2()
                    .gap_2()
                    .rounded_md()
                    .items_center()
                    .cursor_pointer()
                    .text_sm()
                    .when(selected, |this| {
                        this.bg(primary.opacity(0.12)).text_color(primary)
                    })
                    .when(!selected, |this| this.text_color(theme.foreground))
                    .hover(|this| this.bg(muted))
                    // 右键只开菜单，不动当前选中的歌单：查看 / 播放 / 下一首播放
                    // 各有各的语义，不该顺带切走用户正在看的那张表。
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if event.is_right_click() {
                            return;
                        }
                        this.switch_playlist(index, cx);
                    }))
                    // 改名 / 删除都收进右键：常驻的小图标会把歌单名挤短，
                    // 而这两个操作本来就不常用。
                    .context_menu(move |menu, _, _| {
                        let mut menu = menu
                            .item(menu_item(
                                &view,
                                MenuAction::ViewPlaylist(index),
                                "查看",
                                Some(IconName::Eye),
                                false,
                            ))
                            // 空歌单没有可播的东西：菜单项留着并置灰，
                            // 用户至少能看出这个功能在哪、为什么点不了。
                            .item(if count == 0 {
                                PopupMenuItem::new("播放")
                                    .icon(IconName::Play)
                                    .disabled(true)
                            } else {
                                menu_item(
                                    &view,
                                    MenuAction::PlayPlaylist(index),
                                    "播放",
                                    Some(IconName::Play),
                                    false,
                                )
                            })
                            .item(if count == 0 {
                                PopupMenuItem::new("下一首播放")
                                    .icon(IconName::CornerDownRight)
                                    .disabled(true)
                            } else {
                                menu_item(
                                    &view,
                                    MenuAction::PlayPlaylistNext(index),
                                    "下一首播放",
                                    Some(IconName::CornerDownRight),
                                    false,
                                )
                            })
                            .separator();
                        if !transient {
                            menu = menu.item(menu_item(
                                &view,
                                MenuAction::RenamePlaylist(index),
                                "重命名歌单",
                                Some(IconName::PencilLine),
                                false,
                            ));
                        }
                        if transient {
                            menu.item(menu_item(
                                &view,
                                MenuAction::DeletePlaylist(index),
                                "清空列表",
                                Some(IconName::Trash),
                                false,
                            ))
                        } else if removable {
                            menu.item(menu_item(
                                &view,
                                MenuAction::DeletePlaylist(index),
                                "删除歌单",
                                Some(IconName::Trash),
                                false,
                            ))
                        } else {
                            // 只剩一张时不给删，但把菜单项留着并置灰：
                            // 用户至少能看出这个功能在哪、为什么点不了。
                            menu.item(
                                PopupMenuItem::new("删除歌单")
                                    .icon(IconName::Trash)
                                    .disabled(true),
                            )
                        }
                    })
                    .child(
                        Icon::new(if transient {
                            IconName::FilePlus
                        } else {
                            IconName::Music
                        })
                        .size(px(14.0))
                        .text_color(if selected {
                            primary
                        } else {
                            muted_foreground
                        }),
                    )
                    .child(
                        div()
                            .id(format!("playlist-name:{index}"))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(playlist.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_foreground)
                            .child(if count == 0 {
                                String::new()
                            } else {
                                count.to_string()
                            }),
                    ),
            );
        }

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(44.0))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted_foreground)
                            .child("我的歌单"),
                    )
                    .child(
                        div()
                            .id("new-playlist")
                            .test_support()
                            .child(
                                Button::new("new-playlist-button")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Plus)
                                    .tooltip("新建歌单"),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_name_dialog(NameTarget::New, window, cx)
                            })),
                    ),
            )
            .child(rows.pt_2())
            .into_any_element()
    }
}
