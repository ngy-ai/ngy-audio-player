//! 置顶小窗里的内容：当前句、下一句，以及悬停时才露出的工具条。
//!
//! 拖动不做鼠标跟随：给文字块挂一块「窗口拖动热区」，Windows 会把它当成标题栏
//! （`HTCAPTION`）交给系统处理，DPI 换算和贴边都由系统负责。代价是热区不能盖住
//! 工具条上的按钮 —— 盖住的话点按钮也会变成拖窗口，所以工具条放在热区外面。

use gpui_kit::assets::IconName;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
// `gpui_kit::*` 与 `component::*` 各带一个 `white` 和 `Size`，这里点名要 gpui 的。
use gpui_kit::{Size, rgba, white, *};

use super::super::settings::write_setting;
use super::super::view::PlayerView;
use super::config::{Config, LyricAlign};

/// 当前句 / 下一句的基准字号。桌面歌词离眼睛远，比界面正文大一圈。
const CURRENT_SIZE: f32 = 26.0;
const NEXT_SIZE: f32 = 17.0;
/// 工具条高度固定：出现 / 消失时不牵动上面两行字的位置。
const TOOLBAR_HEIGHT: f32 = 24.0;
/// 字号倍数的上下限与步长。太小看不清，太大会把窗口撑出屏幕。
pub(super) const MIN_SCALE: f32 = 0.7;
pub(super) const MAX_SCALE: f32 = 1.6;
pub(super) const DEFAULT_SCALE: f32 = 1.0;
const SCALE_STEP: f32 = 0.1;
/// 字号倍数存进设置，下次开窗沿用。
pub(super) const SCALE_KEY: &str = "desktop-lyrics.size";
/// 面板尺寸的默认值与上下限（逻辑像素）。太窄放不下一句词，太高会盖住半个屏幕。
pub(super) const DEFAULT_WIDTH: f32 = 880.0;
pub(super) const DEFAULT_HEIGHT: f32 = 128.0;
pub(super) const MIN_WIDTH: f32 = 320.0;
pub(super) const MAX_WIDTH: f32 = 2400.0;
pub(super) const MIN_HEIGHT: f32 = 72.0;
pub(super) const MAX_HEIGHT: f32 = 800.0;
/// 用户拖出来的尺寸也存进设置：下次开窗还是他调好的样子。
pub(super) const WIDTH_KEY: &str = "desktop-lyrics.width";
pub(super) const HEIGHT_KEY: &str = "desktop-lyrics.height";
/// 底板颜色：半透明深色（`0xRRGGBBAA`）。鼠标移上来才铺，平时透明。
const BACKDROP: u32 = 0x1010_14B4;
/// 描边色：半透明黑。平时没有底板，白字压在浅色壁纸上全靠它勾出轮廓。
const STROKE: u32 = 0x0000_0099;
/// 描边偏移（逻辑像素）。一个像素就够，再多会糊成一团。
const STROKE_SHIFT: f32 = 1.0;

/// 拖右下角调整大小时的起点：按下那一刻的鼠标位置与窗口尺寸。
struct Resizing {
    from: Point<Pixels>,
    size: Size<Pixels>,
}

pub(in crate::ui::player_view) struct DesktopLyrics {
    /// 主视图。这个小窗关不掉主界面上的开关，点 ✕ 时回头把开关一起清掉。
    owner: WeakEntity<PlayerView>,
    /// 当前这一句。前奏时是空的：只亮下一句，用户也知道有词。
    current: String,
    /// 下一句，没有就留空（最后一句之后不再显示东西）。
    next: String,
    /// 锁住：不再挂拖动热区，看词时手一抖不会把窗口挪走。
    locked: bool,
    /// 字号倍数，`1.0` 是基准字号。
    scale: f32,
    /// 鼠标在窗口里：只有这时候才铺底板、露工具条，平时只剩漂浮的歌词。
    hovered: bool,
    /// 正在拖右下角改尺寸。`None` 表示没在拖。
    resizing: Option<Resizing>,
    /// 总在最前、对齐方式、配色。
    pub(super) config: Config,
    /// 设置面板开着：这时窗口内容整个换成设置，不再画歌词。
    pub(super) config_open: bool,
}

impl DesktopLyrics {
    pub(super) fn new(
        owner: WeakEntity<PlayerView>,
        current: String,
        next: String,
        scale: f32,
        config: Config,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            owner,
            current,
            next,
            locked: false,
            scale,
            hovered: false,
            resizing: None,
            config,
            config_open: false,
        }
    }

    /// 主视图每拍推一次。文字没变就不重绘，别让一个静止的窗口白烧 CPU。
    pub(super) fn set_lines(&mut self, current: String, next: String, cx: &mut Context<Self>) {
        if self.current == current && self.next == next {
            return;
        }
        self.current = current;
        self.next = next;
        cx.notify();
    }

    /// 现在写着的两行（当前句、下一句）。只有测试要核对，正式代码用不到。
    #[cfg(test)]
    pub(in crate::ui::player_view) fn lines(&self) -> (&str, &str) {
        (&self.current, &self.next)
    }

    /// 改字号并记住：桌面歌词的观感因人而异，重开窗口不该退回默认值。
    fn nudge_scale(&mut self, delta: f32, cx: &mut Context<Self>) {
        let scale = (self.scale + delta).clamp(MIN_SCALE, MAX_SCALE);
        if (scale - self.scale).abs() < 0.001 {
            return;
        }
        self.scale = scale;
        write_setting(SCALE_KEY, &format!("{scale:.2}"));
        cx.notify();
    }

    /// 拖右下角：窗口右下角跟着鼠标走，宽高同时改。
    ///
    /// 系统边框里没有能拖的边（`WindowKind::PopUp` 不认 `is_resizable`），
    /// 尺寸只能自己管。鼠标在窗口内就收得到 move，够用。
    fn drag_resize(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let Some(resizing) = &self.resizing else {
            return;
        };
        let delta = event.position - resizing.from;
        let target = clamp_size(
            f32::from(resizing.size.width) + f32::from(delta.x),
            f32::from(resizing.size.height) + f32::from(delta.y),
        );
        // 到了上下限就别再喊平台改尺寸，省得每帧一次空 SetWindowPos。
        let current = window.bounds().size;
        if f32::from(target.width) == f32::from(current.width)
            && f32::from(target.height) == f32::from(current.height)
        {
            return;
        }
        window.resize(target);
    }

    /// 松手时把尺寸记下来，下次开窗沿用。
    fn finish_resize(&mut self, _: &MouseUpEvent, window: &mut Window, _: &mut Context<Self>) {
        self.save_size(window);
    }

    /// 收尾一次缩放：没在拖就什么都不做，在拖就把当前尺寸写进设置。
    fn save_size(&mut self, window: &Window) {
        if self.resizing.take().is_none() {
            return;
        }
        let size = window.bounds().size;
        write_setting(WIDTH_KEY, &format!("{:.0}", f32::from(size.width)));
        write_setting(HEIGHT_KEY, &format!("{:.0}", f32::from(size.height)));
    }

    /// 右下角的缩放手柄，只在悬停时露出来。
    fn render_resize_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("desktop-lyrics-resize")
            .test_support()
            .absolute()
            .right(px(2.0))
            .bottom(px(2.0))
            .size(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeUpLeftDownRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.resizing = Some(Resizing {
                        from: window.mouse_position(),
                        size: window.bounds().size,
                    });
                    cx.notify();
                }),
            )
            // 鼠标还在手柄这一小块里时的移动先到这儿；出了手柄再由根元素接。
            .on_mouse_move(cx.listener(Self::drag_resize))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_resize))
            .child(
                Icon::new(IconName::Maximize2)
                    .size(px(12.0))
                    .text_color(white().opacity(0.7)),
            )
            .into_any_element()
    }

    /// 工具条固定在窗口底边。它不参与上面的垂直居中布局 ——
    /// 否则改字号、换行把歌词撑高撑矮时，按钮会跟着上下跳。
    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let lock = if self.locked {
            IconName::LockKeyhole
        } else {
            IconName::LockKeyholeOpen
        };
        h_flex()
            .id("desktop-lyrics-toolbar")
            .test_support()
            .absolute()
            .bottom(px(2.0))
            .left_0()
            .right_0()
            .h(px(TOOLBAR_HEIGHT))
            .gap_1()
            .items_center()
            .justify_center()
            .child(tool_button(
                cx,
                "desktop-lyrics-lock",
                icon(lock),
                |this, _, _, cx| {
                    this.locked = !this.locked;
                    cx.notify();
                },
            ))
            .child(tool_button(
                cx,
                "desktop-lyrics-smaller",
                label("A-"),
                |this, _, _, cx| {
                    this.nudge_scale(-SCALE_STEP, cx);
                },
            ))
            .child(tool_button(
                cx,
                "desktop-lyrics-larger",
                label("A+"),
                |this, _, _, cx| {
                    this.nudge_scale(SCALE_STEP, cx);
                },
            ))
            .child(tool_button(
                cx,
                "desktop-lyrics-close",
                icon(IconName::X),
                |this, _, window, cx| {
                    // 窗口只能关掉自己这一个；主界面上的开关由它自己清。
                    if let Some(owner) = this.owner.upgrade() {
                        owner.update(cx, |view, cx| view.forget_desktop_lyrics(cx));
                    }
                    window.remove_window();
                },
            ))
            .child(tool_button(
                cx,
                "desktop-lyrics-config",
                icon(IconName::Settings),
                |this, _, _, cx| {
                    this.config_open = true;
                    cx.notify();
                },
            ))
            .into_any_element()
    }

    /// 两行歌词。对齐方式只影响这里，工具条和缩放手柄不动。
    fn render_lyrics(&self) -> AnyElement {
        let current_size = px(CURRENT_SIZE * self.scale);
        let next_size = px(NEXT_SIZE * self.scale);
        let (current_color, next_color) = self.config.palette.colors();
        let locked = self.locked;
        let current = self.current.clone();
        let next = self.next.clone();
        let align = self.config.align;

        v_flex()
            .id("desktop-lyrics-drag")
            .test_support()
            .w_full()
            .gap_1()
            .py_1()
            // 锁着就不挂拖动热区：这时用户是在看词，不是挪窗口。
            .when(!locked, |this| {
                this.window_control_area(WindowControlArea::Drag)
            })
            .when(align == LyricAlign::Left, |this| this.items_start())
            .when(align == LyricAlign::Center, |this| this.items_center())
            .when(align == LyricAlign::Right, |this| this.items_end())
            .child(stroked_text(
                current,
                current_size,
                FontWeight::SEMIBOLD,
                current_color,
            ))
            .when(!next.is_empty(), |this| {
                this.child(stroked_text(
                    next.clone(),
                    next_size,
                    FontWeight::NORMAL,
                    next_color,
                ))
            })
            .into_any_element()
    }
}

/// 带描边的歌词。平时底板是透明的，白字压在浅色壁纸上会糊在一起；
/// gpui 没有文字描边，只能把同样的字按四个方向各画一遍垫在主字下面。
///
/// 偏移层用绝对定位：不参与布局，主字撑多高就多高，对齐仍由外层决定。
fn stroked_text(text: String, size: Pixels, weight: FontWeight, color: Hsla) -> AnyElement {
    let mut layers: Vec<AnyElement> = Vec::new();
    for (dx, dy) in [
        (-STROKE_SHIFT, 0.0),
        (STROKE_SHIFT, 0.0),
        (0.0, -STROKE_SHIFT),
        (0.0, STROKE_SHIFT),
    ] {
        layers.push(
            div()
                .absolute()
                .left(px(dx))
                .top(px(dy))
                .text_size(size)
                .font_weight(weight)
                .text_color(rgba(STROKE))
                .child(text.clone())
                .into_any_element(),
        );
    }
    div()
        .relative()
        .children(layers)
        .child(
            div()
                .text_size(size)
                .font_weight(weight)
                .text_color(color)
                .child(text),
        )
        .into_any_element()
}

impl Render for DesktopLyrics {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = self.hovered;
        let config_open = self.config_open;

        let root = v_flex()
            .id("desktop-lyrics")
            .test_support()
            .relative()
            .size_full()
            .justify_center()
            .px_6()
            .py_2()
            .rounded_lg()
            // 平时透明：歌词贴着桌面，不挡壁纸。鼠标移上来才铺底板，
            // 让人看清边界，也方便点工具条和缩放手柄。设置面板始终要底板。
            .when(hovered || config_open, |this| this.bg(rgba(BACKDROP)))
            .text_color(white())
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                if !*hovered {
                    // 拖到窗口外松手收不到 mouse up，这里顺手收尾，别留下拖动状态。
                    this.save_size(window);
                }
                if this.hovered == *hovered {
                    return;
                }
                this.hovered = *hovered;
                cx.notify();
            }))
            .on_mouse_move(cx.listener(Self::drag_resize))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_resize));

        if config_open {
            // 设置面板盖住歌词：窗口本来就小，挤在一起既看不清也不好点。
            return root.child(self.render_config(cx)).into_any_element();
        }

        root.child(self.render_lyrics())
            .when(hovered, |this| {
                this.child(self.render_toolbar(cx))
                    .child(self.render_resize_handle(cx))
            })
            .into_any_element()
    }
}

/// 把拖出来的尺寸夹到允许的范围。太小放不下一句词，太大会盖住半个屏幕。
pub(super) fn clamp_size(width: f32, height: f32) -> Size<Pixels> {
    size(
        px(width.clamp(MIN_WIDTH, MAX_WIDTH)),
        px(height.clamp(MIN_HEIGHT, MAX_HEIGHT)),
    )
}

/// 工具条上的一个小按钮：深色底上的一点白，悬停才亮。
pub(super) fn tool_button(
    cx: &mut Context<DesktopLyrics>,
    id: &'static str,
    child: AnyElement,
    on_click: impl Fn(&mut DesktopLyrics, &ClickEvent, &mut Window, &mut Context<DesktopLyrics>)
    + 'static,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .px_1()
        .py_0p5()
        .rounded_sm()
        .cursor_pointer()
        .hover(|this| this.bg(white().opacity(0.18)))
        .child(child)
        .on_click(cx.listener(on_click))
        .into_any_element()
}

pub(super) fn icon(name: IconName) -> AnyElement {
    Icon::new(name)
        .size(px(14.0))
        .text_color(white().opacity(0.85))
        .into_any_element()
}

fn label(text: &'static str) -> AnyElement {
    div()
        .text_xs()
        .text_color(white().opacity(0.85))
        .child(text)
        .into_any_element()
}
