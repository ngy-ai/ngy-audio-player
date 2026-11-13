//! 单行文字放不下时的横向滚动（跑马灯）。
//!
//! 只有真的放不下才滚：先按实际字体量一遍像素宽度，放得下就照旧静止 + 省略号。
//! 滚的时候画两遍同样的文字，位移正好等于「一遍 + 留白」，滚完一轮接回开头，
//! 接缝处看不出跳变。

use std::time::Duration;

use gpui_kit::component::*;
use gpui_kit::*;

/// 滚动速度（像素 / 秒）。再快长标题就读不完，再慢像卡住。
const SPEED: f32 = 48.0;

/// 两遍文字之间的留白：接缝处两遍不会粘成一串。
const GAP: f32 = 32.0;

/// 一行文字：放得下就静止显示（超出用省略号），放不下就横向来回滚。
///
/// - `available`：这一行能用的宽度，只有调用方知道；
/// - `font_size`：量宽度要用，必须和 `make` 里设的字号一致；
/// - `make`：只负责样式，内容由这里填 —— 滚动时同一份样式要画两遍。
pub(super) fn marquee_line(
    window: &Window,
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    available: Pixels,
    font_size: Pixels,
    make: impl Fn(SharedString) -> Div,
) -> AnyElement {
    let text = text.into();
    let width = measure_line(window, &text, font_size);

    if width <= available {
        return div()
            .w_full()
            .min_w_0()
            .truncate()
            .child(make(text))
            .into_any_element();
    }

    let distance = width + px(GAP);
    let duration = Duration::from_secs_f32((distance.as_f32() / SPEED).max(2.0));

    // 外层是视口：多余部分裁掉；内层是一个不收缩的横排，靠 `left` 平移。
    h_flex()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .items_center()
        .child(
            h_flex()
                .flex_none()
                .items_center()
                .gap(px(GAP))
                .relative()
                .child(make(text.clone()))
                .child(make(text))
                .with_animation(id, Animation::new(duration).repeat(), move |this, delta| {
                    this.left(px(-distance.as_f32() * delta))
                }),
        )
        .into_any_element()
}

/// 按当前字体量出一行文字的像素宽度。
fn measure_line(window: &Window, text: &str, font_size: Pixels) -> Pixels {
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .layout_line(text, font_size, &[run], None)
        .width
}
