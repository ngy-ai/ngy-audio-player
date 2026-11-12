//! 曲目列表：一行一首，可拖动换序，右键菜单管删除、定位与跨列表归类。
//!
//! 行使用 `uniform_list` 只构建视口内的部分；几万首时仍只付出几十行的绘制的代价。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::PlaybackState;

use super::super::menu::{MenuAction, TrackTransfer, menu_item, playlist_submenu};
use super::super::seek::format_time;
use super::super::view::PlayerView;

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

impl PlayerView {
    pub(super) fn render_track_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let container = v_flex().id("playlist").flex_1().min_h_0();

        if self.active_tracks().is_empty() {
            return container
                .child(
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child("列表是空的。\n\n拖文件进来，或者用「文件」菜单打开文件 / 文件夹。"),
                )
                .into_any_element();
        }
        if self.view.is_empty() {
            return container
                .child(
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child("没有匹配的曲目。换个关键字，或者点上面的搜索标记清掉过滤。"),
                )
                .into_any_element();
        }

        let rows = cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
            range
                .filter_map(|position| this.render_playlist_row(position, window, cx))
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
                .p_2(),
            )
            .into_any_element()
    }

    /// `position` 是可见行号，`index` 仍是曲目列表里的真实下标。
    fn render_playlist_row(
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
        let duration_text = track
            .duration
            .map(|duration| format_time(duration.as_secs_f64()))
            .unwrap_or_else(|| "—".into());
        let subtitle = if track.artist.is_empty() {
            track.format.clone()
        } else {
            format!("{} · {}", track.artist, track.format)
        };
        let choices = Rc::new(self.other_playlists());

        Some(
            v_flex()
                .h(px(56.0))
                .pb_1()
                .child(
                    h_flex()
                        .id(format!("track:{index}"))
                        .test_support()
                        .flex_none()
                        .h(px(52.0))
                        .px_3()
                        .gap_2()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |this| {
                            this.bg(primary.opacity(0.10))
                                .border_l_2()
                                .border_color(primary)
                        })
                        .hover(|this| this.bg(muted))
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
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.play_position(position, window, cx);
                        }))
                        .child(
                            div()
                                .w(px(18.0))
                                .flex()
                                .justify_center()
                                .text_xs()
                                .text_color(if selected { primary } else { muted_foreground })
                                .child(if is_current {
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
                                }),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .truncate()
                                        .text_color(if selected { primary } else { foreground })
                                        .child(track.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(muted_foreground)
                                        .child(subtitle),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted_foreground)
                                .child(duration_text),
                        )
                        // 行的操作都收进右键菜单：排序靠拖动，删除、定位和归类不需要常驻按钮。
                        .context_menu({
                            let view = cx.entity().downgrade();
                            let choices = choices.clone();
                            move |menu, window, cx| {
                                let menu = menu
                                    .item(menu_item(
                                        &view,
                                        MenuAction::RemoveTrack(index),
                                        "从列表移除",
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
                                    // 删文件不可撤销，和上面「只动列表」的两项隔开。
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
                        }),
                )
                .into_any_element(),
        )
    }
}
