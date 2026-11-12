//! 正在播放面板：左边封面，右边标题 / 艺人 / 规格 + 歌词 + 频谱。
//!
//! 歌词需要一块能滚动的横向空间，塞在封面下面会把整个面板挤出窗口高度，
//! 所以改成左右两栏。

use gpui_kit::assets::IconName;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_audio_engine::Reading;

use super::super::view::PlayerView;

/// 频谱条区域高度。
pub(super) const SPECTRUM_HEIGHT: f32 = 96.0;

impl PlayerView {
    pub(super) fn render_now_playing(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;
        let border = theme.border;
        let primary = theme.primary;

        let current_track = self.playing.clone();
        let title = current_track
            .as_ref()
            .map(|track| track.title.clone())
            .unwrap_or_else(|| "还没有正在播放的曲目".into());
        let artist = current_track
            .as_ref()
            .map(|track| {
                if track.artist.is_empty() {
                    // 没有艺人标签是常态（纯音乐、试听文件），别在这儿塞引导语，
                    // 那会让人误以为正在播的曲目信息丢了。
                    if track.album.is_empty() {
                        "未知艺人".to_string()
                    } else {
                        track.album.clone()
                    }
                } else {
                    track.artist.clone()
                }
            })
            .unwrap_or_else(|| "把音频文件拖进来，或者从「文件」菜单打开".into());
        let spec_line = current_track
            .as_ref()
            .map(|track| track.spec_line())
            .unwrap_or_else(|| {
                "支持 MP3 / FLAC / WAV / M4A / OGG / Opus / WMA / APE / DSD 等".into()
            });
        let album = current_track
            .as_ref()
            .map(|track| track.album.clone())
            .unwrap_or_default();
        // 广播 / 现场录音素材会带 bext、iXML：有就多说一句，没有就不显示。
        let broadcast_line = current_track.as_ref().and_then(|track| {
            let broadcast = track.broadcast.as_ref()?;
            let mut parts = Vec::new();
            if let Some(description) = &broadcast.description {
                parts.push(description.clone());
            }
            if let Some(originator) = &broadcast.originator {
                parts.push(originator.clone());
            }
            if let Some(seconds) =
                broadcast.time_reference_seconds(track.sample_rate.unwrap_or(48_000))
            {
                parts.push(format!("时间参考 {seconds:.3} s"));
            }
            if broadcast.ixml.is_some() {
                parts.push("iXML".into());
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        });

        let cover_element: AnyElement = match &self.cover {
            Some(image) => img(image.clone())
                .size(px(260.0))
                .flex_shrink_0()
                .rounded_xl()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size(px(260.0))
                .flex_shrink_0()
                .rounded_xl()
                .bg(muted)
                .border_1()
                .border_color(border)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Music)
                        .size(px(88.0))
                        .text_color(muted_foreground.opacity(0.55)),
                )
                .into_any_element(),
        };

        let spectrum_element = h_flex()
            .h(px(SPECTRUM_HEIGHT))
            .w_full()
            .max_w(px(420.0))
            .items_end()
            .gap(px(2.0))
            .children(self.levels.iter().enumerate().map(|(band, level)| {
                // 静音时留一条 2px 的基线：看起来像「待机」，而不是界面画错了。
                let height = (level * SPECTRUM_HEIGHT).max(2.0);
                let peak = self.peaks.get(band).copied().unwrap_or(*level).max(*level);
                // 峰值线不能比柱子还低，也不能顶出画布。
                let peak_top = (peak * SPECTRUM_HEIGHT)
                    .max(height + 2.0)
                    .min(SPECTRUM_HEIGHT);
                // 四段竖着堆：顶部留白 → 峰值线 → 峰值与柱顶之间的空隙 → 柱子。
                // 这样不用绝对定位就能画出「保持线」。
                v_flex()
                    .flex_1()
                    .h_full()
                    .justify_end()
                    .child(div().h(px((SPECTRUM_HEIGHT - peak_top).max(0.0))))
                    .child(
                        div()
                            .h(px(1.5))
                            .w_full()
                            .rounded(px(1.0))
                            .bg(primary.opacity(0.55)),
                    )
                    .child(div().h(px((peak_top - height).max(0.0))).w_full())
                    .child(
                        div()
                            .h(px(height))
                            .w_full()
                            .rounded(px(2.0))
                            .bg(primary.opacity(0.30 + 0.70 * level)),
                    )
            }));

        // 响度表：积分 / 短时 / 瞬时 + 真峰值。静音时显示「—」，不显示 -inf。
        let loudness = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.loudness)
            .unwrap_or(Reading::SILENT);
        let scale_row = h_flex()
            .w_full()
            .max_w(px(420.0))
            .gap_3()
            .items_center()
            .text_xs()
            .text_color(muted_foreground)
            .child(div().child(format!("积分 {}", db_text(loudness.integrated))))
            .child(div().child(format!("短时 {}", db_text(loudness.short_term))))
            .child(div().child(format!("瞬时 {}", db_text(loudness.momentary))))
            .child(div().child(format!("真峰 {} dBTP", db_text(loudness.true_peak))));

        let spectrum_block = v_flex()
            .w_full()
            .items_center()
            .gap_1()
            .child(spectrum_element)
            .child(scale_row);

        let title_block = v_flex()
            .w_full()
            .flex_none()
            .items_center()
            .gap_1()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_center()
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted_foreground)
                    .text_center()
                    .child(artist),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted_foreground)
                    .text_center()
                    .child(if album.is_empty() {
                        spec_line
                    } else {
                        format!("{album} · {spec_line}")
                    }),
            )
            .children(broadcast_line.map(|line| {
                div()
                    .text_xs()
                    .text_color(muted_foreground)
                    .text_center()
                    .max_w(px(420.0))
                    .truncate()
                    .child(line)
            }));

        // 这一页是从左下角的当前曲目点开的，所以顶上留一个回到歌单的出口。
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(44.0))
                    .px_6()
                    .gap_3()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .id("now-playing-back")
                            .test_support()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_xs()
                            .cursor_pointer()
                            .text_color(muted_foreground)
                            .hover(|this| this.bg(muted))
                            .child("‹ 返回歌单")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.now_playing_open = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_foreground)
                            .child("正在播放"),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .items_center()
                    .justify_center()
                    .gap_8()
                    .px_8()
                    .child(cover_element)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .max_w(px(440.0))
                            .items_center()
                            .gap_3()
                            .py_6()
                            // 标题在顶部、频谱在底部，中间整块留给歌词。
                            .child(title_block)
                            .child(self.render_lyrics(cx))
                            .child(spectrum_block),
                    ),
            )
            .into_any_element()
    }
}

/// 读数转文本：-inf（静音）显示成「—」，其它保留一位小数。
fn db_text(value: f32) -> String {
    if value.is_finite() {
        format!("{value:.1}")
    } else {
        "—".into()
    }
}
