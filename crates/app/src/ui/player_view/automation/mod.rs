//! 自动化曲线编辑：轨道下方可折叠的附加子轨道。
//!
//! 分层：
//!
//! * `geometry` —— 帧 ↔ 像素、值 ↔ 高度、命中半径与曲线采样的纯函数；
//! * `types` —— 拖拽载荷，渲染层与画布外壳共用；
//! * `lane` —— 子轨道与轨道头条带的渲染；
//! * `edit` —— 改工程、撤销、折叠状态；
//! * `tests` —— 纯几何与曲线一致性单测。
//!
//! 曲线**只**通过 `ngy_daw::automation::value_at` 采样：界面画出来的线和混音线程
//! 求出来的值必须来自同一份插值，各写一套迟早会对不上。

mod edit;
mod geometry;
mod lane;
mod types;

#[cfg(test)]
mod tests;

// `AutoPointDrag` 要被时间线画布外壳的兜底 `on_drop` 认出来，得对外可见；
// 几何常量只在本模块内部用，不外泄。
pub(crate) use types::AutoPointDrag;
// 界面的拖动用例要直接构造落点，只在测试构建里对外可见。
#[cfg(test)]
pub(crate) use types::PointDrop;
