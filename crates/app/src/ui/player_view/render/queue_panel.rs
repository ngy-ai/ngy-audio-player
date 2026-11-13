//! 播放列表抽屉：底部那排的队列按钮拉开，列出真正送进引擎的那一份队列。
//!
//! 和左边歌单栏是两回事：左边是曲库，这里是「现在这条播放列表」。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::PlaybackState;

use super::super::menu::{MenuAction, menu_item};
use super::super::seek::format_time;
use super::super::view::PlayerView;

/// 抽屉宽度：够放「标题 + 歌手」两列文字，又不至于把曲目表压没。
const PANEL_WIDTH: f32 = 340.0;
/// 行高。`uniform_list` 要求定高。
const ROW_HEIGHT: f32 = 48.0;

impl PlayerView {
    /// 抽屉本体。外层负责定位（绝对定位贴在内容区右侧），这里只管这一列。
    pub(super) fn render_queue_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let background = theme.background;
        let border = theme.border;

        let count = self.queue.len();
        let current = self.queue_position();

        v_flex()
            .w(px(PANEL_WIDTH))
            .h_full()
            .flex_none()
            .bg(background)
            .border_l_1()
            .border_color(border)
            .child(self.render_queue_head(count, cx))
            .child(self.render_queue_rows(current, cx))
            .into_any_element()
    }

    fn render_queue_head(&self, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted_foreground = theme.muted_foreground;
        let view = cx.entity().downgrade();
        let choices = self.real_playlists();

        // 「收藏全部」要问一句收进哪张表，所以是个下拉而不是直接执行。
        let collect = Button::new("queue-collect-button")
            .ghost()
            .small()
            .label("收藏全部")
            .dropdown_menu(move |menu, _, _| {
                if choices.is_empty() {
                    return menu.item(
                        gpui_kit::component::menu::PopupMenuItem::new("先新建一张歌单")
                            .disabled(true),
                    );
                }
                let mut menu = menu;
                for (id, name) in &choices {
                    menu = menu.item(menu_item(
                        &view,
                        MenuAction::CollectQueueTo(*id),
                        name.clone(),
                        Some(IconName::Music),
                        false,
                    ));
                }
                menu
            });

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
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("播放列表"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child(format!("{count} 首")),
            )
            .child(div().flex_1())
            .when(count > 0, |this| {
                this.child(div().id("queue-collect").test_support().child(collect))
                    .child(
                        div()
                            .id("queue-clear")
                            .test_support()
                            .child(
                                Button::new("queue-clear-button")
                                    .ghost()
                                    .small()
                                    .label("清空"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.clear_queue(cx))),
                    )
            })
            .into_any_element()
    }

    fn render_queue_rows(&self, current: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let container = v_flex().flex_1().min_h_0();

        if self.queue.is_empty() {
            return container
                .child(
                    div().p_4().text_xs().text_color(muted_foreground).child(
                        "播放列表还是空的。\n\n「播放全部」或者点歌单里的一首，就会填进来。",
                    ),
                )
                .into_any_element();
        }

        let rows = cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
            range
                .filter_map(|position| this.render_queue_row(position, current, window, cx))
                .collect::<Vec<_>>()
        });
        container
            .relative()
            .child(
                uniform_list("queue-rows", self.queue.len(), move |range, window, cx| {
                    rows(range, window, cx)
                })
                .flex_1()
                .min_h_0()
                .py_1()
                .track_scroll(&self.queue_scroll),
            )
            // `uniform_list` 只负责滚动，不画滚动条：队列几百首时看不出还有多少在下面。
            .child(
                div()
                    .id("queue-scrollbar")
                    .test_support()
                    .absolute()
                    .inset_0()
                    .child(Scrollbar::vertical(&self.queue_scroll).viewport_from_layout()),
            )
            .into_any_element()
    }

    fn render_queue_row(
        &self,
        position: usize,
        current: Option<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let track = self.queue.get(position)?;
        let theme = cx.theme();
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let foreground = theme.foreground;
        let primary = theme.primary;
        let playing = matches!(
            self.snapshot.as_ref().map(|snapshot| snapshot.state),
            Some(PlaybackState::Playing)
        );
        let is_current = current == Some(position);
        let duration = track
            .duration
            .map(|duration| format_time(duration.as_secs_f64()))
            .unwrap_or_else(|| "—".into());
        let artist = if track.artist.is_empty() {
            "未知歌手".to_string()
        } else {
            track.artist.clone()
        };

        Some(
            h_flex()
                .id(format!("queue-row:{position}"))
                .test_support()
                .w_full()
                .h(px(ROW_HEIGHT))
                .px_3()
                .gap_2()
                .items_center()
                .cursor_pointer()
                .when(is_current, |this| this.bg(primary.opacity(0.10)))
                .hover(|this| this.bg(muted))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // 右键只开菜单，别顺手把这一首播了。
                    if event.is_right_click() {
                        return;
                    }
                    this.play_queue_at(position, window, cx);
                }))
                .context_menu({
                    let view = cx.entity().downgrade();
                    move |menu, _, _| {
                        menu.item(menu_item(
                            &view,
                            MenuAction::RemoveFromQueue(position),
                            "从播放列表移除",
                            Some(IconName::Trash),
                            false,
                        ))
                    }
                })
                .child(
                    div()
                        // 队列常有几百首，三位数在 20px 里放不下会折成两行。
                        .w(px(28.0))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(if is_current {
                            primary
                        } else {
                            muted_foreground
                        })
                        .child(if is_current && playing {
                            Icon::new(IconName::AudioLines)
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
                                .truncate()
                                .text_sm()
                                .text_color(if is_current { primary } else { foreground })
                                .child(track.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(muted_foreground)
                                .child(artist),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child(duration),
                )
                .into_any_element(),
        )
    }
}
