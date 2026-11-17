//! 片段拖拽：载荷带着抓取偏移与 Shift 细调标记，落点由轨道行的 `on_drag_move` 记下。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;

/// 拖动片段时带的数据。落点由轨道行的 `on_drag_move` 记下来。
#[derive(Clone)]
pub(super) struct ClipDrag {
    pub(super) clip_id: u64,
    pub(super) title: String,
    /// 鼠标在片段内的抓取位置（像素）。拖拽预览构造时才拿得到，靠共享单元回填，
    /// 落点减去它，片段左边缘才不会跳到鼠标下面。
    pub(super) grab: Rc<Cell<f32>>,
    /// 拖动中是否按住 `Shift`（临时关掉吸附）。`on_drop` 拿不到修饰键，
    /// 只能从 `on_drag_move` 里记下来。
    pub(super) fine: Rc<Cell<bool>>,
}

impl Render for ClipDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.title.clone())
    }
}
