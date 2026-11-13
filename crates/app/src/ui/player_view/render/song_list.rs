//! 歌单页：歌单信息头 + 曲目表格。
//!
//! 表格是「序号 / 歌曲名称 / 歌手 / 时长 / 添加时间」五列，后四列点表头排序；
//! 行使用 `uniform_list` 只构建视口内的部分，几万首时也只付出几十行的代价。

use std::rc::Rc;
use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::PlaybackState;

use super::super::menu::{MenuAction, TrackTransfer, menu_item, playlist_submenu};
use super::super::queue::SortKey;
use super::super::seek::format_time;
use super::super::view::PlayerView;

/// 各列宽度。表头与行共用同一组常量，只改一处不会错位。
const COL_INDEX: f32 = 44.0;
const COL_ARTIST: f32 = 180.0;
const COL_DURATION: f32 = 80.0;
const COL_ADDED: f32 = 130.0;
/// 行高。`uniform_list` 要求定高，所以行的内容不能再撑开。
const ROW_HEIGHT: f32 = 40.0;

/// 拖动列表行的载荷。`from` 是按下时的真实下标，落点由接收行决定。
#[derive(Clone)]
struct TrackDrag {
    from: usize,
    title: String,
}

impl Render for TrackDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm()
            .child(self.title.clone())
    }
}

/// 加入时间显示成「2026-11-12」。按本地时区换算，和系统时钟一致。
fn format_date(time: SystemTime) -> String {
    let local: chrono::DateTime<chrono::Local> = time.into();
    local.format("%Y-%m-%d").to_string()
}

impl PlayerView {
    pub(super) fn render_song_list(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_playlist_head(cx))
            .child(self.render_column_header(cx))
            .child(self.render_song_rows(cx))
            .into_any_element()
    }

    /// 歌单信息头：封面占位、歌单名（可改名）、曲目数、播放全部 / 搜索 / 更多。
    fn render_playlist_head(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let border = theme.border;

        let Some(playlist) = self.playlists.get(self.active) else {
            return div().into_any_element();
        };
        let name = playlist.name.clone();
        let count = playlist.tracks.len();
        // 「外部打开」的名字是系统交进来的文件堆出来的，没有改的余地。
        let editable = !playlist.transient;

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
            .when(editable, |this| {
                this.child(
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
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.rename_current_playlist(window, cx)
                        })),
                )
            });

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

    /// 表头。序号列不参与排序，其余四列点一下就按那一列排。
    fn render_column_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted_foreground = theme.muted_foreground;

        let mut row = h_flex()
            .flex_none()
            .h(px(34.0))
            .px_6()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .text_xs()
            .text_color(muted_foreground)
            .child(div().w(px(COL_INDEX)).child("#"));
        for column in SortKey::COLUMNS {
            let width = match column {
                SortKey::Title => None,
                SortKey::Artist => Some(COL_ARTIST),
                SortKey::Duration => Some(COL_DURATION),
                SortKey::Added => Some(COL_ADDED),
                // `COLUMNS` 里没有这一项，分支只为让 match 穷尽。
                SortKey::Manual => None,
            };
            row = row.child(self.render_header_cell(column, width, cx));
        }
        row.into_any_element()
    }

    fn render_header_cell(
        &self,
        column: SortKey,
        width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let primary = theme.primary;
        let foreground = theme.foreground;
        let active = self.sort == column;
        // 升序 / 降序用文字箭头表示：图标集里没有专用的排序箭头，而箭头本身
        // 就是最直接的提示，不需要额外的悬停解释。
        let arrow = match (active, self.sort_desc) {
            (true, true) => " ↓",
            (true, false) => " ↑",
            _ => "",
        };
        let cell = h_flex()
            .id(format!("sort:{}", column.slug()))
            .test_support()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .when(active, |this| this.text_color(primary))
            .hover(|this| this.text_color(foreground))
            .on_click(cx.listener(move |this, _, _, cx| this.sort_by_column(column, cx)))
            .child(
                div()
                    .truncate()
                    .child(format!("{}{arrow}", column.column())),
            );
        match width {
            Some(width) => cell.w(px(width)).flex_none().into_any_element(),
            None => cell.flex_1().min_w_0().into_any_element(),
        }
    }

    fn render_song_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let container = v_flex().id("playlist").flex_1().min_h_0();

        if self.active_tracks().is_empty() {
            return container
                .child(div().p_6().text_xs().text_color(muted_foreground).child(
                    "这个歌单还是空的。\n\n拖文件进来，或者用「文件」菜单打开文件 / 文件夹。",
                ))
                .into_any_element();
        }
        if self.view.is_empty() {
            return container
                .child(
                    div()
                        .p_6()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child("没有匹配的曲目。换个关键字，或者点上面的搜索标记清掉过滤。"),
                )
                .into_any_element();
        }

        let rows = cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
            range
                .filter_map(|position| this.render_song_row(position, window, cx))
                .collect::<Vec<_>>()
        });
        container
            .child(
                uniform_list(
                    "playlist-rows",
                    self.view.len(),
                    move |range, window, cx| rows(range, window, cx),
                )
                .flex_1()
                .min_h_0()
                .px_4()
                .py_1(),
            )
            .into_any_element()
    }

    /// `position` 是可见行号，`index` 仍是曲目列表里的真实下标。
    fn render_song_row(
        &self,
        position: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let index = *self.view.get(position)?;
        let track = self.active_tracks().get(index)?;
        let theme = cx.theme();
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let foreground = theme.foreground;
        let primary = theme.primary;
        let playing = matches!(
            self.snapshot.as_ref().map(|snapshot| snapshot.state),
            Some(PlaybackState::Playing)
        );
        let selected = self.current_index() == Some(index);
        let is_current = selected && playing;
        // `Some(checked)` 表示正处在多选模式：序号列换成勾选框，点行只改选择。
        let batch = self.batch.as_ref().map(|chosen| chosen.contains(&index));
        let duration_text = track
            .duration
            .map(|duration| format_time(duration.as_secs_f64()))
            .unwrap_or_else(|| "—".into());
        let added_text = self.playlists[self.active]
            .added_at(index)
            .map(format_date)
            .unwrap_or_else(|| "—".into());
        let artist_text = if track.artist.is_empty() {
            "未知歌手".to_string()
        } else {
            track.artist.clone()
        };
        let choices = Rc::new(self.other_playlists());

        Some(
            h_flex()
                .id(format!("track:{index}"))
                .test_support()
                // 行必须撑满整宽：否则 `flex_1` 的歌名列会缩到文字宽度，
                // 后面的歌手 / 时长 / 添加时间就跟表头对不上了。
                .w_full()
                .flex_none()
                .h(px(ROW_HEIGHT))
                .px_2()
                .gap_2()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .when(batch == Some(true), |this| this.bg(primary.opacity(0.08)))
                .when(batch.is_none() && selected, |this| {
                    this.bg(primary.opacity(0.10))
                        .border_l_2()
                        .border_color(primary)
                })
                .hover(|this| this.bg(muted))
                // 多选模式下不开拖：拖动换序会把「选中的是哪几首」搅乱。
                .when(batch.is_none(), |this| {
                    this
                        // 整行可拖：按住任何位置拖动都能换顺序，松手时由落点行接手。
                        .on_drag(
                            TrackDrag {
                                from: index,
                                title: track.title.clone(),
                            },
                            |drag, _, _, cx| cx.new(|_| drag.clone()),
                        )
                        .drag_over::<TrackDrag>(move |style, _, _, _| {
                            style
                                .bg(primary.opacity(0.10))
                                .border_1()
                                .border_color(primary)
                        })
                        .on_drop(cx.listener(move |this, drag: &TrackDrag, _, cx| {
                            this.move_track_to(drag.from, index, cx);
                        }))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // 右键只弹菜单：别顺手把这一首播了，也别改动多选。
                    if event.is_right_click() {
                        return;
                    }
                    if this.batch.is_some() {
                        this.toggle_batch(index, cx);
                    } else {
                        this.play_position(position, window, cx);
                    }
                }))
                .child(
                    div()
                        .w(px(COL_INDEX))
                        .flex()
                        .justify_center()
                        .text_xs()
                        .text_color(if selected { primary } else { muted_foreground })
                        .child(match batch {
                            Some(checked) => {
                                let primary_foreground = theme.primary_foreground;
                                if checked {
                                    div()
                                        .size(px(16.0))
                                        .rounded_sm()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(primary)
                                        .child(
                                            Icon::new(IconName::Check)
                                                .size(px(12.0))
                                                .text_color(primary_foreground),
                                        )
                                        .into_any_element()
                                } else {
                                    div()
                                        .size(px(16.0))
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(muted_foreground)
                                        .into_any_element()
                                }
                            }
                            None => {
                                if is_current {
                                    Icon::new(IconName::AudioLines)
                                        .size(px(14.0))
                                        .text_color(primary)
                                        .into_any_element()
                                } else if selected {
                                    Icon::new(IconName::Pause)
                                        .size(px(14.0))
                                        .text_color(primary)
                                        .into_any_element()
                                } else {
                                    div().child(format!("{}", position + 1)).into_any_element()
                                }
                            }
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(if selected { primary } else { foreground })
                        .child(track.title.clone()),
                )
                .child(
                    div()
                        .w(px(COL_ARTIST))
                        .flex_none()
                        .truncate()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child(artist_text),
                )
                .child(
                    div()
                        .w(px(COL_DURATION))
                        .flex_none()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child(duration_text),
                )
                .child(
                    div()
                        .w(px(COL_ADDED))
                        .flex_none()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child(added_text),
                )
                // 行的操作都收进右键菜单：排序靠表头，删除、定位和归类不需要常驻按钮。
                .context_menu({
                    let view = cx.entity().downgrade();
                    let choices = choices.clone();
                    move |menu, window, cx| {
                        let menu = menu
                            .item(menu_item(
                                &view,
                                MenuAction::RemoveTrack(index),
                                "从歌单移除",
                                Some(IconName::Trash),
                                false,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::RevealTrack(index),
                                "定位文件",
                                Some(IconName::FolderOpen),
                                false,
                            ))
                            .separator()
                            // 删文件不可撤销，和上面「只动歌单」的两项隔开。
                            .item(menu_item(
                                &view,
                                MenuAction::DeleteTrackFile(index),
                                "从本地删除",
                                Some(IconName::Delete),
                                false,
                            ))
                            .separator();
                        let menu = playlist_submenu(
                            menu,
                            &view,
                            &choices,
                            TrackTransfer::Add,
                            index,
                            window,
                            cx,
                        );
                        playlist_submenu(
                            menu,
                            &view,
                            &choices,
                            TrackTransfer::Move,
                            index,
                            window,
                            cx,
                        )
                    }
                })
                .into_any_element(),
        )
    }
}
