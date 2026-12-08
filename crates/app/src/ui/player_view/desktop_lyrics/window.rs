//! 主视图这一侧的接线：开窗、关窗，以及把「当前句 + 下一句」推进那个置顶小窗。
//!
//! 窗口用 [`WindowKind::PopUp`]：Windows 上它就是 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW`
//! 的顶层窗口，置顶、不进任务栏，也不用写平台代码。

use std::time::Instant;

use gpui_kit::*;

use ngy_audio_engine::meta::TrackMeta;

use super::super::lyrics::Lyrics;
use super::super::settings::read_setting;
use super::super::view::PlayerView;
use super::config;
use super::topmost::{WINDOW_TITLE, apply_topmost};
use super::view::{
    DEFAULT_HEIGHT, DEFAULT_SCALE, DEFAULT_WIDTH, DesktopLyrics, HEIGHT_KEY, MAX_SCALE, MIN_SCALE,
    SCALE_KEY, WIDTH_KEY, clamp_size,
};

/// 距屏幕底边的留白：压在任务栏上面一点，不跟它打架。
const BOTTOM_GAP: f32 = 96.0;

impl PlayerView {
    /// 底栏的「桌面歌词」开关：开着就收起来，关着就开一个。
    pub(in crate::ui::player_view) fn toggle_desktop_lyrics(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.desktop_lyrics_window.is_some() {
            self.close_desktop_lyrics(cx);
            return;
        }
        let (current, next) = self.desktop_lyrics_lines();
        let scale = desktop_lyrics_scale();
        let settings = config::read();
        let owner = cx.entity().downgrade();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(desktop_lyrics_bounds(cx))),
            titlebar: Some(TitlebarOptions {
                title: Some(WINDOW_TITLE.into()),
                // 自绘：不要系统标题栏，整块窗口都归歌词。
                appears_transparent: true,
                traffic_light_position: None,
            }),
            kind: WindowKind::PopUp,
            // 拖动热区要 `is_movable` 才会被系统当成标题栏。
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            // 歌词底下要透出壁纸，窗口本身必须是透明的。
            window_background: WindowBackgroundAppearance::Transparent,
            // 不抢焦点：用户刚点完底栏，焦点该留在主窗口上。
            focus: false,
            ..WindowOptions::default()
        };
        let opened = cx.open_window(options, move |_window, cx| {
            cx.new(|cx| DesktopLyrics::new(owner, current, next, scale, settings, cx))
        });
        let handle = match opened {
            Ok(handle) => handle,
            Err(error) => {
                self.notice = Some((format!("打不开桌面歌词窗口：{error:#}"), Instant::now()));
                cx.notify();
                return;
            }
        };
        self.desktop_lyrics = handle.entity(cx).ok();
        // PopUp 窗口天生是置顶的；用户把「总在最前」关掉过，开窗后要立刻取消。
        if !settings.topmost {
            apply_topmost(false);
        }
        let handle: AnyWindowHandle = handle.into();
        self.desktop_lyrics_window = Some(handle);
        // 主窗口关掉时把歌词窗一起带走：否则应用会剩一个只有歌词的窗口不肯退出。
        window.on_window_should_close(cx, move |_, cx| {
            let _ = cx.update_window(handle, |_, window, _| window.remove_window());
            true
        });
        cx.notify();
    }

    /// 关掉桌面歌词窗口，并把底栏上的开关一起复位。
    pub(in crate::ui::player_view) fn close_desktop_lyrics(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.desktop_lyrics_window.take() {
            // 窗口可能已经被用户用别的方式关掉了：删不掉就算了，状态照样清。
            let _ = cx.update_window(handle, |_, window, _| window.remove_window());
        }
        self.forget_desktop_lyrics(cx);
    }

    /// 只清状态、不碰窗口：小窗自己点 ✕ 时走这条，窗口由它自己关。
    pub(in crate::ui::player_view) fn forget_desktop_lyrics(&mut self, cx: &mut Context<Self>) {
        self.desktop_lyrics = None;
        self.desktop_lyrics_window = None;
        cx.notify();
    }

    /// 把当前这句推给桌面歌词。没开窗时什么都不做。
    pub(in crate::ui::player_view) fn sync_desktop_lyrics(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.desktop_lyrics.clone() else {
            return;
        };
        let (current, next) = self.desktop_lyrics_lines();
        view.update(cx, |view, cx| view.set_lines(current, next, cx));
    }

    /// 桌面歌词要写哪两行。窗口没开也要算得出来：开窗那一刻就要填进去。
    fn desktop_lyrics_lines(&self) -> (String, String) {
        lines_for(
            self.lyrics.as_ref(),
            self.lyric_line,
            self.playing.as_deref(),
        )
    }
}

/// 两行该写什么：有歌词就跟着高亮行走，没歌词拿曲名顶上 —— 别留一个空窗口
/// 让用户以为功能坏了。
pub(super) fn lines_for(
    lyrics: Option<&Lyrics>,
    line: Option<usize>,
    playing: Option<&TrackMeta>,
) -> (String, String) {
    let Some(lyrics) = lyrics.filter(|lyrics| !lyrics.is_empty()) else {
        return match playing {
            Some(track) => (track.title.clone(), "暂无歌词".into()),
            None => ("未在播放".into(), String::new()),
        };
    };
    let lines = lyrics.lines();
    // 间奏的空行留一个音符占位，否则窗口会突然塌下去一行。
    let pick = |index: usize| -> Option<String> {
        lines.get(index).map(|line| {
            if line.text.trim().is_empty() {
                "♪".to_string()
            } else {
                line.text.clone()
            }
        })
    };
    match line {
        // 前奏：当前句还没有，把第一句当下句亮着，用户至少知道有词。
        None => (String::new(), pick(0).unwrap_or_default()),
        Some(index) => (
            pick(index).unwrap_or_default(),
            pick(index + 1).unwrap_or_default(),
        ),
    }
}

/// 窗口位置：屏幕水平居中、靠下，稍后用户自己拖走。尺寸用上次调好的。
fn desktop_lyrics_bounds(cx: &App) -> Bounds<Pixels> {
    let preferred = desktop_lyrics_size();
    let Some(display) = cx.primary_display() else {
        return Bounds::new(point(px(80.0), px(80.0)), preferred);
    };
    let screen = display.default_bounds();
    // 小屏（或高缩放的笔记本）上别超出屏幕宽度。
    let width = preferred.width.min(screen.size.width * 0.9);
    let origin = point(
        screen.origin.x + (screen.size.width - width) / 2.0,
        screen.origin.y + screen.size.height - preferred.height - px(BOTTOM_GAP),
    );
    Bounds::new(origin, size(width, preferred.height))
}

/// 上次拖出来的窗口尺寸；没存过或存坏了就用默认值。
fn desktop_lyrics_size() -> Size<Pixels> {
    size_or_default(
        read_setting(WIDTH_KEY).as_deref(),
        read_setting(HEIGHT_KEY).as_deref(),
    )
}

/// 从设置里读出的宽高，缺失或写坏了回默认值，再夹到允许范围。
pub(super) fn size_or_default(width: Option<&str>, height: Option<&str>) -> Size<Pixels> {
    let pick = |value: Option<&str>, fallback: f32| {
        value
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(fallback)
    };
    clamp_size(pick(width, DEFAULT_WIDTH), pick(height, DEFAULT_HEIGHT))
}

/// 字号倍数从设置里来，坏值一律当默认值处理。
fn desktop_lyrics_scale() -> f32 {
    read_setting(SCALE_KEY)
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|scale| scale.is_finite())
        .map(|scale| scale.clamp(MIN_SCALE, MAX_SCALE))
        .unwrap_or(DEFAULT_SCALE)
}
