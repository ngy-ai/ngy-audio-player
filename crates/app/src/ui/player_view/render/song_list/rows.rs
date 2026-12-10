//! 曲目行：定高、可拖换序、右键菜单；外面套一层 `uniform_list` 只建视口内的行。

use std::rc::Rc;
use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::PlaybackState;

use super::columns::{COL_ADDED, COL_ARTIST, COL_DURATION, COL_INDEX};
use crate::ui::player_view::menu::{MenuAction, TrackTransfer, menu_item, playlist_submenu};
use crate::ui::player_view::seek::format_time;
use crate::ui::player_view::view::PlayerView;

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
    pub(super) fn render_song_rows(&self, cx: &mut Context<Self>) -> AnyElement {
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
                        .child("没有匹配的曲目。换个关键字，或者清空上面的搜索框。"),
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
                            .item(menu_item(
                                &view,
                                MenuAction::CopyTrackPath(index),
                                "复制文件位置",
                                Some(IconName::Copy),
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
