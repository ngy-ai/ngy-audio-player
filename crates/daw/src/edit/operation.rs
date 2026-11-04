//! 编辑操作的数据定义。位置一律是**原始素材帧**（相对 `Clip.offset`）。
//!
//! 为什么不存「上一步之后」的坐标：那样每插入一个操作，前面所有操作的语义
//! 都会跟着变，撤销之后更难对上。所有操作都指同一张原始素材，先合成映射表
//! 再一次性取样，谁先谁后只影响最终形状，不影响坐标含义。

use serde::{Deserialize, Serialize};

use crate::time::Frames;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditOperation {
    /// 只保留素材 `[start, end)`，其余丢掉。
    Trim { start: Frames, end: Frames },
    /// 删掉素材 `[start, end)`，前后直接拼起来。
    Delete { start: Frames, end: Frames },
    /// 在素材第 `at` 帧处插入 `length` 帧静音。
    InsertSilence { at: Frames, length: Frames },
}
