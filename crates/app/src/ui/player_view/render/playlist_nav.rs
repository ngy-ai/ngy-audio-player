//! 左侧歌单栏：切歌单、新建、改名、删除。
//!
//! 一列到底，选中项高亮；曲目数贴在名字右边，省掉第二行文字。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::dialogs::NameTarget;
use super::super::view::PlayerView;

impl PlayerView {
    pub(super) fn render_playlist_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let primary = theme.primary;
        let danger = theme.danger;

        // 名字旁边的小按钮：点击区比图标大一圈，顺手拦住冒泡，别触发切歌单。
        let row_action = |id: String, icon: IconName, warning: bool| {
            div()
                .id(id)
                .test_support()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .rounded_full()
                .cursor_pointer()
                .opacity(0.45)
                .hover(|this| this.opacity(1.0))
                .when(warning, |this| this.text_color(danger))
                .child(Icon::new(icon).size(px(12.0)))
        };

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
            let editable = playlist.id;
            let count = playlist.tracks.len();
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
                    .on_click(cx.listener(move |this, _, _, cx| this.switch_playlist(index, cx)))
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
                    )
                    .when(!transient, |this| {
                        this.child(
                            row_action(
                                format!("playlist-rename:{index}"),
                                IconName::PencilLine,
                                false,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_name_dialog(NameTarget::Rename(editable), window, cx);
                                },
                            )),
                        )
                    })
                    .when(removable, |this| {
                        this.child(
                            row_action(format!("playlist-remove:{index}"), IconName::X, true)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    // 不拦下来的话，点 × 会先把这个歌单切到前台再弹确认。
                                    cx.stop_propagation();
                                    if transient {
                                        // 文件还在磁盘上，清空不需要确认。
                                        this.clear_external_list(cx);
                                    } else {
                                        this.confirm_remove_playlist(index, window, cx);
                                    }
                                })),
                        )
                    }),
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
