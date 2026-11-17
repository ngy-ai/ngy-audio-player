//! 列表行：空状态、拖动换序、右键菜单、搜索过滤、排序。
//!
//! 一个主题一个子模块：`render`（空状态与只建可见行）、`order`（换序与落点）、
//! `menu`（右键删除 / 删除文件 / 归类到别的歌单）、`search`（过滤）、`sort`（表头排序）。

mod menu;
mod order;
mod render;
mod search;
mod sort;
