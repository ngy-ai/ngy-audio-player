//! 底部传输控制：进度条、当前曲目入口、上一首 / 播放 / 下一首、播放方式、音量。
//!
//! 左下角这一块就是「现在在听什么」：点它展开右侧的正在播放面板。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::PlaybackState;
use ngy_daw::time::frames_to_seconds;

use super::super::seek::{format_time, snapshot_can_seek};
use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::marquee::marquee_line;

/// 左下角当前曲目卡片的宽度。控制行左右两侧等宽，播放键才能落在正中。
const ENTRY_WIDTH: f32 = 260.0;
/// 卡片里的小封面边长。
const ENTRY_COVER: f32 = 40.0;
/// 卡片内边距（`px_1`）与封面到文字的间距（`gap_2`）。
const ENTRY_PAD: f32 = 4.0;
const ENTRY_GAP: f32 = 8.0;

impl PlayerView {
    pub(super) fn render_footer(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;

        let timeline = self.mode == ViewMode::Timeline;
        // 时间线模式下播放列表的 snapshot 不更新，位置要改读 DAW 的播放头。
        let (position, duration, can_seek) = if timeline {
            let rate = self.project.sample_rate;
            let length = self.project.length();
            let head = self.daw_position();
            // 有工程且有输出引擎时，拖动预览、松手定位。
            (
                head,
                frames_to_seconds(length, rate),
                length > 0 && self.daw.is_some(),
            )
        } else {
            (
                self.snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.position)
                    .unwrap_or(0.0),
                self.snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.duration)
                    .unwrap_or(0.0),
                snapshot_can_seek(self.snapshot.as_ref()),
            )
        };
        let volume = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.volume)
            .unwrap_or(0.8);

        let count = if timeline {
            format!("{} 轨", self.project.tracks.len())
        } else if self.playing.is_none() {
            String::new()
        } else if let Some(index) = self.current_index() {
            format!("{}/{}", index + 1, self.active_tracks().len())
        } else if let Some(position) = self.queue_position() {
            // 正在响的这首不在当前歌单里（外部打开只进播放列表）：按队列算，
            // 否则这里会一直挂着「0/758」，看着像没在播。
            format!("{}/{}", position + 1, self.queue.len())
        } else {
            format!("0/{}", self.active_tracks().len())
        };

        let progress_row = h_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .w(px(44.0))
                    .text_xs()
                    .text_color(muted_foreground)
                    .child(format_time(position)),
            )
            .child(
                div().flex_1().child(
                    Slider::new(&self.progress)
                        .horizontal()
                        // 没在播东西时滑块是灰的：点它不该产生任何位置变化。
                        .disabled(!can_seek),
                ),
            )
            .child(
                div()
                    .w(px(44.0))
                    .text_xs()
                    .text_color(muted_foreground)
                    .child(format_time(duration)),
            );

        let controls_row = h_flex()
            .items_center()
            .justify_between()
            .child(self.render_now_playing_entry(window, cx))
            .child(self.render_transport(cx))
            .child(
                h_flex()
                    .w(px(ENTRY_WIDTH))
                    .gap_2()
                    .items_center()
                    .justify_end()
                    .child(div().text_xs().text_color(muted_foreground).child(count))
                    // 变速时留一个角标：菜单关掉之后界面还得看得出当前不是原速。
                    .when((self.speed - 1.0).abs() > 0.001, |this| {
                        this.child(
                            div()
                                .px_1()
                                .rounded_md()
                                .bg(muted)
                                .text_xs()
                                .child(format!("{:.2}×", self.speed)),
                        )
                    })
                    // A/B 角标跟着菜单走：设了点就显示，真正在循环时才写成「A/B 循环」。
                    .when(
                        !timeline && (self.ab_start.is_some() || self.ab_end.is_some()),
                        |this| {
                            this.child(div().px_1().rounded_md().bg(muted).text_xs().child(
                                if self.ab_loop_range().is_some() {
                                    "A/B 循环"
                                } else {
                                    "A/B"
                                },
                            ))
                        },
                    )
                    .child(
                        Icon::new(if volume <= 0.001 {
                            IconName::VolumeX
                        } else {
                            IconName::Volume2
                        })
                        .size(px(16.0))
                        .text_color(muted_foreground),
                    )
                    .child(
                        // 音量条让出一点宽度给右边的两个按钮，右侧总宽不变，
                        // 播放键才还落在正中。
                        div()
                            .w(px(60.0))
                            .child(Slider::new(&self.volume).horizontal()),
                    )
                    // 播放列表抽屉的开关，位置照着网易云放最右边。
                    .when(!timeline, |this| {
                        this.child(
                            div()
                                .id("queue-toggle")
                                .test_support()
                                .rounded_md()
                                .when(self.queue_open, |this| this.bg(muted))
                                .child(
                                    Button::new("queue-toggle-button")
                                        .ghost()
                                        .small()
                                        .icon(IconName::ListMusic)
                                        .tooltip(if self.queue_open {
                                            "收起播放列表"
                                        } else {
                                            "播放列表"
                                        }),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_open = !this.queue_open;
                                    cx.notify();
                                })),
                        )
                    })
                    // 桌面歌词：把当前这句挂到桌面上那块置顶小窗里。
                    .when(!timeline, |this| {
                        this.child(
                            div()
                                .id("desktop-lyrics-toggle")
                                .test_support()
                                .rounded_md()
                                .when(self.desktop_lyrics_window.is_some(), |this| this.bg(muted))
                                .child(
                                    Button::new("desktop-lyrics-toggle-button")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Captions)
                                        .tooltip(if self.desktop_lyrics_window.is_some() {
                                            "关闭桌面歌词"
                                        } else {
                                            "桌面歌词"
                                        }),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_desktop_lyrics(window, cx);
                                })),
                        )
                    }),
            );

        v_flex()
            .flex_none()
            .px_6()
            .pt_3()
            .pb_4()
            .gap_2()
            .border_t_1()
            .border_color(border)
            .child(progress_row)
            .child(controls_row)
            .into_any_element()
    }

    /// 左下角的当前曲目：小封面 + 曲名 + 歌手，点一下展开 / 收起正在播放面板。
    fn render_now_playing_entry(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let border = theme.border;
        let primary = theme.primary;
        let open = self.now_playing_open;

        // 文字列的可视宽度：卡片宽度减掉内边距、封面和间距（`flex_1` + `min_w_0` 之后就这么宽）。
        let text_width = ENTRY_WIDTH - ENTRY_PAD * 2.0 - ENTRY_COVER - ENTRY_GAP;
        // 量宽度用的字号必须和下面的 `text_sm` / `text_xs` 对得上：rem = 主题字号。
        let title_size = theme.font_size * 0.875;
        let artist_size = theme.font_size * 0.75;

        let title = self
            .playing
            .as_ref()
            .map(|track| track.title.clone())
            .unwrap_or_else(|| "未在播放".into());
        let artist = self
            .playing
            .as_ref()
            .map(|track| {
                if track.artist.is_empty() {
                    track.album.clone()
                } else {
                    track.artist.clone()
                }
            })
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "点这里看正在播放".into());

        let cover: AnyElement = match &self.cover {
            Some(image) => img(image.clone())
                .size(px(ENTRY_COVER))
                .flex_none()
                .rounded_md()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size(px(ENTRY_COVER))
                .flex_none()
                .rounded_md()
                .bg(muted)
                .border_1()
                .border_color(border)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Music)
                        .size(px(18.0))
                        .text_color(muted_foreground.opacity(0.65)),
                )
                .into_any_element(),
        };

        h_flex()
            .id("now-playing-entry")
            .test_support()
            .w(px(ENTRY_WIDTH))
            .flex_none()
            .gap_2()
            .items_center()
            .px_1()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .when(open, |this| this.bg(primary.opacity(0.10)))
            .hover(|this| this.bg(muted))
            .on_click(cx.listener(|this, _, _, cx| {
                this.now_playing_open = !this.now_playing_open;
                cx.notify();
            }))
            .child(cover)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    // 曲名和歌手都可能很长：放不下就滚起来，别把卡片撑破。
                    .child(marquee_line(
                        window,
                        "now-playing-title",
                        title,
                        px(text_width),
                        title_size,
                        move |text| {
                            div()
                                .text_sm()
                                .when(open, |this| this.text_color(primary))
                                .child(text)
                        },
                    ))
                    .child(marquee_line(
                        window,
                        "now-playing-artist",
                        artist,
                        px(text_width),
                        artist_size,
                        move |text| div().text_xs().text_color(muted_foreground).child(text),
                    )),
            )
            .into_any_element()
    }

    fn render_transport(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted;
        // 两套视图各有自己的引擎：时间线看 DAW，歌单看播放器快照。
        let playing = if self.mode == ViewMode::Timeline {
            self.daw.as_ref().is_some_and(|engine| engine.is_playing())
        } else {
            matches!(
                self.snapshot.as_ref().map(|snapshot| snapshot.state),
                Some(PlaybackState::Playing)
            )
        };
        let play_icon = if playing {
            IconName::Pause
        } else {
            IconName::Play
        };

        // 播放方式只有一种状态：随机 / 列表循环 / 单曲循环 / 顺序播放，
        // 点一下换下一个。拆成「随机开关 + 循环按钮」会让用户要按两次才说清新状态。
        let mode_button = Button::new("play-mode-button")
            .ghost()
            .small()
            .icon(self.play_mode.icon())
            .tooltip(format!(
                "{}（点击切换到{}）",
                self.play_mode.label(),
                self.play_mode.next().label()
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                this.play_mode = this.play_mode.next();
                if let Some(player) = &this.player {
                    player.set_mode(this.mode());
                }
                cx.notify();
            }));

        h_flex()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_full()
            .bg(muted.opacity(0.55))
            .items_center()
            .child(
                Button::new("prev")
                    .ghost()
                    .icon(IconName::SkipBack)
                    .on_click(cx.listener(|this, _, window, cx| this.step(-1, window, cx))),
            )
            .child(
                // Button 是 RenderOnce，挂不上 test_support，包一层给它一个可观测的身份。
                div().id("play-slot").test_support().child(
                    Button::new("play")
                        .primary()
                        .rounded_full()
                        .w(px(44.0))
                        .h(px(44.0))
                        .icon(play_icon)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.mode == ViewMode::Timeline {
                                this.daw_toggle(cx);
                            } else {
                                this.toggle(window, cx);
                            }
                        })),
                ),
            )
            .child(
                Button::new("next")
                    .ghost()
                    .icon(IconName::SkipForward)
                    .on_click(cx.listener(|this, _, window, cx| this.step(1, window, cx))),
            )
            .child(div().id("play-mode").test_support().child(mode_button))
            .into_any_element()
    }
}
