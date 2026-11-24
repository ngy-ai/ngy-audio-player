//! 主界面组装：顶栏、主体（歌单栏 + 曲目表 / 正在播放）、提示条、传输控制。
//!
//! 每一块在自己的文件里：`render/header.rs`、`render/playlist_nav.rs`、
//! `render/song_list.rs`、`render/now_playing.rs`、`render/lyrics.rs`、
//! `render/footer.rs`；`render/marquee.rs` 是文字放不下时的滚动。

mod footer;
mod header;
mod lyrics;
mod marquee;
mod now_playing;
mod playlist_nav;
mod queue_panel;
mod song_list;

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::timeline::ViewMode;
use super::view::PlayerView;

/// 左侧歌单栏宽度。
const NAV_WIDTH: f32 = 220.0;

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 颜色先抄成值：下面要建很多闭包，借 `cx` 会冲突。
        let theme = cx.theme();
        let background = theme.background;
        let foreground = theme.foreground;

        let mut root = v_flex()
            .size_full()
            .bg(background)
            .text_color(foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // 焦点在歌单头的搜索框里时键盘归它：否则搜 "new" 会顺手切歌、
                // 退格会移出曲目。Esc 由搜索框自己把焦点还回来。
                if this
                    .search_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                {
                    return;
                }
                // 全仓库只有这一个键盘入口：把 gpui 的修饰键归一化成四个 bool，
                // 剩下的交给键位表。改键、恢复默认、导入都在 `keymap` 模块里。
                let modifiers = &event.keystroke.modifiers;
                let ctrl = modifiers.control || modifiers.platform;
                let Some(action) =
                    this.keymap
                        .lookup(&event.keystroke.key, ctrl, modifiers.shift, modifiers.alt)
                else {
                    return;
                };
                this.run_key_action(action, window, cx);
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_paths(paths.paths().to_vec(), true, window, cx);
            }));

        root = root.child(self.render_header(cx));
        root = root.child(self.render_body(cx));

        // 状态栏贴着控制栏，离播放进度最近，也不挤占头部空间。
        if let Some(status) = self.render_status_bar(cx) {
            root = root.child(status);
        }

        root.child(self.render_footer(window, cx))
    }
}

impl PlayerView {
    /// 主体：播放器是「左边歌单 + 右边曲目表（或正在播放面板）」，
    /// 时间线是整块多轨画布，频谱修复交给面板自己画。
    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.mode == ViewMode::Timeline {
            return self.render_timeline(cx);
        }
        if self.mode == ViewMode::Spectral {
            return match &self.spectral {
                Some(panel) => panel.clone().into_any_element(),
                None => div().flex_1().into_any_element(),
            };
        }

        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;

        let main = if self.now_playing_open {
            self.render_now_playing(cx)
        } else {
            self.render_song_list(cx)
        };

        // 播放列表面板浮在内容之上，而不是并排挤进去：曲目表本来就吃宽度，
        // 再让出一列 340px 会只剩几条能看的字。
        let panel = self.queue_open.then(|| self.render_queue_panel(cx));

        v_flex()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .w(px(NAV_WIDTH))
                            .h_full()
                            .flex_none()
                            .border_r_1()
                            .border_color(border)
                            .bg(muted.opacity(0.35))
                            .child(self.render_playlist_nav(cx)),
                    )
                    .child(main),
            )
            .when_some(panel, |this, panel| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .shadow_lg()
                        .child(panel),
                )
            })
            .into_any_element()
    }
}
