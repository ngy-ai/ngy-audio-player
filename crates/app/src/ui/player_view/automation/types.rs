//! 自动化点的拖拽载荷。渲染层发起、子轨道接收、画布外壳兜底，三处共用这一个类型。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;

/// 正在拖一个自动化点。
///
/// GPUI 会把拖拽载荷克隆进一个 `Entity`，所以跨事件的值都放在 `Rc<Cell>` 里。
/// `applied` 保证子轨道和画布外壳上的两个 `on_drop` 只有一个真的改工程：
/// 指针拖出子轨道高度时，落点会交给外壳那条兜底路径。
#[derive(Clone)]
pub(crate) struct AutoPointDrag {
    pub(super) lane: u64,
    pub(super) index: usize,
    /// 抓取点在点方块内的横坐标，松手时减掉它，点才不会跳到光标中心。
    pub(super) grab: Rc<Cell<f32>>,
    /// 最后一次 `on_drag_move` 得到的子轨道内坐标 (x, y)。
    pub(super) at: Rc<Cell<Option<(f32, f32)>>>,
    /// 按住 Shift：关掉吸附。
    pub(super) fine: Rc<Cell<bool>>,
    /// 按住 Alt：改曲率而不是改位置 / 值。
    pub(super) alt: Rc<Cell<bool>>,
    pub(super) applied: Rc<Cell<bool>>,
    pub(super) label: String,
}

impl AutoPointDrag {
    pub(super) fn new(lane: u64, index: usize, label: impl Into<String>) -> Self {
        Self {
            lane,
            index,
            grab: Rc::new(Cell::new(0.0)),
            at: Rc::new(Cell::new(None)),
            fine: Rc::new(Cell::new(false)),
            alt: Rc::new(Cell::new(false)),
            applied: Rc::new(Cell::new(false)),
            label: label.into(),
        }
    }
}

/// 松手时一个点要落到哪里、带哪些修饰键。
///
/// 单独成类型而不是一排参数：拖点的落点、Shift / Alt 来自拖拽载荷，
/// 测试和右键菜单也直接构造它，参数一多既难读又会踩 clippy 的条数上限。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PointDrop {
    pub(crate) lane: u64,
    pub(crate) index: usize,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) fine: bool,
    pub(crate) alt: bool,
}

impl Render for AutoPointDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.label.clone())
    }
}
