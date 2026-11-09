//! 快捷键映射（X7-2）。
//!
//! 输入事件只在 [`super::render`] 一处进入：那里把 gpui 的 `Keystroke` 归一化成
//! 四个 bool，再交给 `KeyMap::lookup` 查表，动作体平移到 `dispatch` 分发。
//! 于是「硬编码按键判断」全仓库只剩这一处表，改键不用碰任何视图代码。
//!
//! 子模块按职责切：`table` 是纯数据与查表 / 冲突检测（不碰 gpui、不碰磁盘），
//! `store` 管 settings.txt 与 JSON 导入导出，`dialog` 是编辑界面，
//! `dispatch` 管按下之后做什么，测试就近放 `tests`。

mod dialog;
mod dispatch;
mod store;
mod table;

#[cfg(test)]
mod tests;

pub(super) use store::{load_keymap, save_keymap};
pub(super) use table::KeyMap;
