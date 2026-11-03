//! 时间线里跨文件共用的小类型：视图模式与各种拖拽载荷。

use gpui_kit::component::*;
use gpui_kit::*;

/// 主视图当前展示的是哪一套东西。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewMode {
    /// 原来的播放列表 / 正在播放。
    Player,
    /// 多轨时间线。
    Timeline,
    /// 单曲频谱修复。
    Spectral,
}

/// 片段的两端：淡入从起点往右，淡出从终点往左。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FadeEdge {
    In,
    Out,
}

impl FadeEdge {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::In => "淡入",
            Self::Out => "淡出",
        }
    }
}

/// 拖动淡入 / 淡出把手时带的数据。
#[derive(Clone)]
pub(crate) struct FadeDrag {
    pub(super) clip_id: u64,
    pub(super) edge: FadeEdge,
    /// 按下时的鼠标横坐标（窗口坐标）。按住 `Shift` 细调时用它做锚点。
    pub(super) start_x: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    /// 本次拖拽是否处于细调。松手时按这个决定还要不要吸附。
    pub(super) fine: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Render for FadeDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.edge.label())
    }
}

/// 在标尺上拖出导出区间时带的数据。
///
/// 起点不存在这里：gpui 要等指针移动过阈值才算「开始拖拽」，那时已经离开按下点
/// 几十像素了。按下点由标尺的 `on_mouse_down` 记在视图上，这里只是拖拽的类型标记。
#[derive(Clone)]
pub(crate) struct RangeDrag;

impl Render for RangeDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child("导出区间")
    }
}
