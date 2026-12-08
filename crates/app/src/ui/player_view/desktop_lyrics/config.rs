//! 桌面歌词的外观配置：总在最前、对齐方式、配色。
//!
//! 三项都存进 `settings.txt`（`desktop-lyrics.` 前缀），重开窗口沿用。
//! 这里同时放配置面板：它盖在歌词窗上，比另开一个设置窗口省事，
//! 也不会因为窗口本身很小而跑到屏幕外面去。

use gpui_kit::assets::IconName;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
// `gpui_kit::*` 与 `component::*` 各带一份 `white` / `black`，这里点名要 gpui 的。
use gpui_kit::{AnyElement, ClickEvent, Context, FontWeight, Hsla, Window, black, rgba, white, *};

use super::super::settings::{read_setting, write_setting};
use super::topmost::apply_topmost;
use super::view::{DesktopLyrics, icon, tool_button};

pub(super) const TOPMOST_KEY: &str = "desktop-lyrics.topmost";
pub(super) const ALIGN_KEY: &str = "desktop-lyrics.align";
pub(super) const PALETTE_KEY: &str = "desktop-lyrics.palette";

/// 歌词的水平对齐。工具条和缩放手柄不受它影响，永远居中 / 贴角。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LyricAlign {
    Left,
    #[default]
    Center,
    Right,
}

impl LyricAlign {
    pub(super) const ALL: &'static [Self] = &[Self::Left, Self::Center, Self::Right];

    fn label(self) -> &'static str {
        match self {
            Self::Left => "左",
            Self::Center => "中",
            Self::Right => "右",
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }

    pub(super) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|align| align.key() == key)
    }
}

/// 歌词配色。只换字色，底板保持中性深色 —— 壁纸千变万化，底板一变色就容易脏。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Palette {
    #[default]
    White,
    Sky,
    Pink,
    Gold,
}

impl Palette {
    pub(super) const ALL: &'static [Self] = &[Self::White, Self::Sky, Self::Pink, Self::Gold];

    fn label(self) -> &'static str {
        match self {
            Self::White => "默认",
            Self::Sky => "天蓝",
            Self::Pink => "桃粉",
            Self::Gold => "暖金",
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::White => "white",
            Self::Sky => "sky",
            Self::Pink => "pink",
            Self::Gold => "gold",
        }
    }

    pub(super) fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|palette| palette.key() == key)
    }

    /// 当前句、下一句的颜色。下一句统一压到 72% 不透明，保持主次。
    pub(super) fn colors(self) -> (Hsla, Hsla) {
        let current: Hsla = match self {
            Self::White => rgba(0xFFFF_FFFF),
            Self::Sky => rgba(0x8FD6_FFFF),
            Self::Pink => rgba(0xFFA6_C9FF),
            Self::Gold => rgba(0xFFD7_5EFF),
        }
        .into();
        (current, current.opacity(0.72))
    }
}

/// 三项配置。默认值就是最不打扰的那套：置顶、居中、白色。
#[derive(Clone, Copy, Debug)]
pub(super) struct Config {
    pub(super) topmost: bool,
    pub(super) align: LyricAlign,
    pub(super) palette: Palette,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            topmost: true,
            align: LyricAlign::default(),
            palette: Palette::default(),
        }
    }
}

/// 从设置里读配置。缺项用默认值，写坏了也回默认值。
pub(super) fn read() -> Config {
    let defaults = Config::default();
    Config {
        topmost: read_setting(TOPMOST_KEY).map_or(defaults.topmost, |value| value != "0"),
        align: read_setting(ALIGN_KEY)
            .and_then(|value| LyricAlign::from_key(&value))
            .unwrap_or(defaults.align),
        palette: read_setting(PALETTE_KEY)
            .and_then(|value| Palette::from_key(&value))
            .unwrap_or(defaults.palette),
    }
}

impl DesktopLyrics {
    fn set_topmost(&mut self, topmost: bool, cx: &mut Context<Self>) {
        if self.config.topmost == topmost {
            return;
        }
        self.config.topmost = topmost;
        write_setting(TOPMOST_KEY, if topmost { "1" } else { "0" });
        apply_topmost(topmost);
        cx.notify();
    }

    fn set_align(&mut self, align: LyricAlign, cx: &mut Context<Self>) {
        if self.config.align == align {
            return;
        }
        self.config.align = align;
        write_setting(ALIGN_KEY, align.key());
        cx.notify();
    }

    fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.config.palette == palette {
            return;
        }
        self.config.palette = palette;
        write_setting(PALETTE_KEY, palette.key());
        cx.notify();
    }

    /// 配置面板：盖住歌词，点右上角返回。
    pub(super) fn render_config(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .id("desktop-lyrics-config")
            .test_support()
            .size_full()
            .gap_2()
            // 配置面板里不再挂拖动热区：拖窗口去标题区以外的地方，别点在控件上。
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("桌面歌词设置"),
                    )
                    .child(tool_button(
                        cx,
                        "desktop-lyrics-config-close",
                        icon(IconName::X),
                        |this, _, _, cx| {
                            this.config_open = false;
                            cx.notify();
                        },
                    )),
            )
            .child(config_row(
                "总在最前",
                h_flex()
                    .gap_1()
                    .child(chip(
                        cx,
                        "topmost-on",
                        text("开"),
                        self.config.topmost,
                        |this, _, _, cx| this.set_topmost(true, cx),
                    ))
                    .child(chip(
                        cx,
                        "topmost-off",
                        text("关"),
                        !self.config.topmost,
                        |this, _, _, cx| this.set_topmost(false, cx),
                    ))
                    .into_any_element(),
            ))
            .child(config_row(
                "对齐",
                h_flex()
                    .gap_1()
                    .children(LyricAlign::ALL.iter().copied().map(|align| {
                        chip(
                            cx,
                            align_key(align),
                            text(align.label()),
                            self.config.align == align,
                            move |this, _, _, cx| this.set_align(align, cx),
                        )
                    }))
                    .into_any_element(),
            ))
            .child(config_row(
                "配色",
                h_flex()
                    .gap_1()
                    .children(Palette::ALL.iter().copied().map(|palette| {
                        chip(
                            cx,
                            palette_key(palette),
                            swatch(palette),
                            self.config.palette == palette,
                            move |this, _, _, cx| this.set_palette(palette, cx),
                        )
                    }))
                    .into_any_element(),
            ))
            .into_any_element()
    }
}

fn config_row(label: &'static str, control: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(56.0))
                .text_xs()
                .text_color(white().opacity(0.55))
                .child(label),
        )
        .child(control)
        .into_any_element()
}

/// 一枚小胶囊按钮：选中时白底黑字，没选中时白字半透明底。
fn chip(
    cx: &mut Context<DesktopLyrics>,
    id: &'static str,
    child: AnyElement,
    selected: bool,
    on_click: impl Fn(&mut DesktopLyrics, &ClickEvent, &mut Window, &mut Context<DesktopLyrics>)
    + 'static,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .px_2()
        .py_0p5()
        .rounded_sm()
        .text_xs()
        .cursor_pointer()
        .when(selected, |this| {
            this.bg(white().opacity(0.92)).text_color(black())
        })
        .when(!selected, |this| {
            this.bg(white().opacity(0.12))
                .text_color(white().opacity(0.85))
                .hover(|this| this.bg(white().opacity(0.22)))
        })
        .child(child)
        .on_click(cx.listener(on_click))
        .into_any_element()
}

fn text(label: &'static str) -> AnyElement {
    div().child(label).into_any_element()
}

/// 配色选项：一个小色点 + 名字，选中的底色由 `chip` 负责。
fn swatch(palette: Palette) -> AnyElement {
    let (current, _) = palette.colors();
    h_flex()
        .gap_1()
        .items_center()
        .child(div().size(px(8.0)).rounded_full().bg(current))
        .child(palette.label())
        .into_any_element()
}

fn align_key(align: LyricAlign) -> &'static str {
    match align {
        LyricAlign::Left => "align-left",
        LyricAlign::Center => "align-center",
        LyricAlign::Right => "align-right",
    }
}

fn palette_key(palette: Palette) -> &'static str {
    match palette {
        Palette::White => "palette-white",
        Palette::Sky => "palette-sky",
        Palette::Pink => "palette-pink",
        Palette::Gold => "palette-gold",
    }
}
