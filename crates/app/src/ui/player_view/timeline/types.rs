//! 时间线里跨文件共用的小类型：视图模式与淡化把手的拖拽载荷。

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
