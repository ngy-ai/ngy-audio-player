//! 歌单信息头与它下面那排工具：平常一排（播放全部 / 搜索 / 更多），多选时换成批量操作条。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::*;
use gpui_kit::*;

use crate::ui::player_view::menu::{MenuAction, menu_item};
use crate::ui::player_view::view::PlayerView;

impl PlayerView {
    /// 歌单信息头：封面占位、歌单名（可改名）、曲目数、播放全部 / 搜索 / 更多。
    pub(super) fn render_playlist_head(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let border = theme.border;

        let Some(playlist) = self.playlists.get(self.active) else {
            return div().into_any_element();
        };
        let name = playlist.name.clone();
        let count = playlist.tracks.len();

        let cover = div()
            .size(px(96.0))
            .flex_none()
            .rounded_lg()
            .bg(muted)
            .border_1()
            .border_color(border)
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(IconName::Music)
                    .size(px(36.0))
                    .text_color(muted_foreground.opacity(0.55)),
            );

        // 名字后面直接跟铅笔：改名就贴在名字上，不用去左栏右键。
        let name_row = h_flex()
            .gap_1()
            .items_center()
            .child(
                div()
                    .max_w(px(520.0))
                    .truncate()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(
                div()
                    .id("rename-playlist")
                    .test_support()
                    .child(
                        Button::new("rename-playlist-button")
                            .ghost()
                            .small()
                            .icon(IconName::PencilLine)
                            .tooltip("重命名歌单"),
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.rename_current_playlist(window, cx)),
                    ),
            );

        let tools = if self.batch.is_some() {
            self.render_batch_bar(cx)
        } else {
            self.render_head_tools(count, cx)
        };

        h_flex()
            .flex_none()
            .px_6()
            .pt_5()
            .pb_4()
            .gap_4()
            .items_center()
            .child(cover)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(name_row)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_foreground)
                            .child(format!("{count} 首")),
                    )
                    .child(tools),
            )
            .into_any_element()
    }

    /// 平常那一排：播放全部（换掉播放列表）、搜索、更多。
    fn render_head_tools(&self, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let primary = theme.primary;
        let view = cx.entity().downgrade();

        let mut tools = h_flex().gap_2().items_center();
        if count > 0 {
            tools = tools.child(
                Button::new("play-all")
                    .primary()
                    .small()
                    .icon(IconName::Play)
                    .label("播放全部")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.play_all(window, cx);
                    })),
            );
        }
        tools = tools.child(
            div()
                .id("search-tracks")
                .test_support()
                .child(
                    Button::new("search-tracks-button")
                        .ghost()
                        .small()
                        .icon(IconName::Search)
                        .tooltip("搜索当前歌单"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_search_dialog(window, cx))),
        );
        // 三点菜单：整单级的动作都收这里，工具条上只留最常用的播放与搜索。
        tools = tools.child(
            div().id("playlist-more").test_support().child(
                Button::new("playlist-more-button")
                    .ghost()
                    .small()
                    .icon(IconName::Ellipsis)
                    .tooltip("更多操作")
                    .dropdown_menu(move |menu, _, _| {
                        menu.item(menu_item(
                            &view,
                            MenuAction::StartBatch,
                            "批量操作",
                            Some(IconName::ListChecks),
                            false,
                        ))
                        .item(menu_item(
                            &view,
                            MenuAction::AddAllToQueue,
                            "添加全部至播放列表",
                            Some(IconName::ListPlus),
                            false,
                        ))
                    }),
            ),
        );

        // 过滤生效时留一个能一键清掉的标记：列表里少了几首，看起来会像丢了数据。
        if !self.query.is_empty() {
            tools = tools.child(
                h_flex()
                    .id("search-filter")
                    .test_support()
                    .h(px(26.0))
                    .px_2()
                    .gap_1()
                    .rounded_full()
                    .items_center()
                    .text_xs()
                    .bg(primary.opacity(0.14))
                    .text_color(primary)
                    .child(
                        div()
                            .max_w(px(160.0))
                            .truncate()
                            .child(format!("搜索：{}", self.query)),
                    )
                    .child(
                        div()
                            .id("search-clear")
                            .test_support()
                            .size(px(16.0))
                            .rounded_full()
                            .cursor_pointer()
                            .child(Icon::new(IconName::X).size(px(12.0)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.query.clear();
                                this.batch = None;
                                this.refresh_view();
                                cx.notify();
                            })),
                    ),
            );
        }
        tools.into_any_element()
    }

    /// 多选模式那一排：选了多少、全选、批量移除 / 加入播放列表、退出。
    fn render_batch_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let foreground = theme.foreground;
        let muted_foreground = theme.muted_foreground;
        let selected = self.batch_len();
        let total = self.active_tracks().len();
        let all = total > 0 && selected == total;

        let button = |id: &'static str, label: &'static str| {
            div().id(id).test_support().child(
                // 按钮自己的 id 要和外层不同：同一棵树里两个同 id 会让测试查询变成歧义。
                Button::new(format!("{id}-button"))
                    .small()
                    .compact()
                    .label(label),
            )
        };

        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .text_color(foreground)
                    .child(format!("已选 {selected} 首")),
            )
            .child(
                button("batch-all", if all { "取消全选" } else { "全选" })
                    .on_click(cx.listener(|this, _, _, cx| this.batch_toggle_all(cx))),
            )
            .child(
                button("batch-remove", "移出歌单")
                    .on_click(cx.listener(|this, _, _, cx| this.batch_remove(cx))),
            )
            .child(
                button("batch-queue", "加入播放列表")
                    .on_click(cx.listener(|this, _, _, cx| this.batch_add_to_queue(cx))),
            )
            .child(
                button("batch-done", "完成")
                    .on_click(cx.listener(|this, _, _, cx| this.end_batch(cx))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child("点一行切换选中"),
            )
            .into_any_element()
    }
}
