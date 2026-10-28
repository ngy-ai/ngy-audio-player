//! 歌词面板：按播放位置高亮当前行，并且只在换行时滚动。
//!
//! 滚动用的是 `ScrollHandle` + 直接子元素：`scroll_to_item` 取的是子元素的下标，
//! 所以每一行都必须是滚动容器的直接子节点，不能再包一层。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::view::PlayerView;

impl PlayerView {
    pub(super) fn render_lyrics(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let primary = theme.primary;

        // 没在播东西时不需要「加载歌词」入口：没有曲目可挂。
        if self.playing.is_none() {
            return v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .justify_center()
                .px_4()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_foreground.opacity(0.8))
                        .text_center()
                        .child("播放曲目后，这里显示歌词"),
                )
                .into_any_element();
        }

        let source = self
            .lyrics
            .as_ref()
            .map(|lyrics| format!("歌词 · {}", lyrics.file_name()))
            .unwrap_or_else(|| "歌词".into());
        let header = h_flex()
            .w_full()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(muted_foreground)
                    .truncate()
                    .child(source),
            )
            .child(
                Button::new("lyrics-load")
                    .ghost()
                    .small()
                    .compact()
                    .icon(IconName::FileText)
                    .tooltip("加载歌词文件（.lrc / .srt）")
                    .on_click(cx.listener(|this, _, window, cx| this.pick_lyrics(window, cx))),
            );

        let body: AnyElement = match &self.lyrics {
            Some(lyrics) => {
                let current = self.lyric_line;
                let mut list = v_flex()
                    .id("lyrics")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.lyrics_scroll)
                    .py_2()
                    .gap_0p5();
                for (index, line) in lyrics.lines().iter().enumerate() {
                    let active = current == Some(index);
                    let time = line.time;
                    list = list.child(
                        div()
                            .id(format!("lyric:{index}"))
                            .test_support()
                            .flex_none()
                            .px_2()
                            .py_1()
                            .text_center()
                            // 空行（间奏）留一个空格，占住一行高度。
                            .child(if line.text.is_empty() {
                                " ".to_string()
                            } else {
                                line.text.clone()
                            })
                            .when(active, |this| {
                                this.text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(primary)
                            })
                            .when(!active, |this| {
                                this.text_sm().text_color(muted_foreground.opacity(0.85))
                            })
                            // 只有带时间轴的行能点：没时间的行点了也没法跳。
                            .when_some(time, |this, time| {
                                this.cursor_pointer()
                                    .hover(|this| this.text_color(primary))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.seek_to_lyric(time, cx);
                                    }))
                            }),
                    );
                }
                list.into_any_element()
            }
            None => v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .justify_center()
                .gap_2()
                .px_4()
                .child(
                    Icon::new(IconName::ScrollText)
                        .size(px(24.0))
                        .text_color(muted_foreground.opacity(0.5)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_foreground)
                        .text_center()
                        .child("没有歌词。\n把同名 .lrc / .srt 放在音频旁边，或者点右上角加载。"),
                )
                .into_any_element(),
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .gap_1()
            .child(header)
            .child(body)
            .into_any_element()
    }
}
