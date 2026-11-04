//! 编辑操作的数据定义。位置一律是**原始素材帧**（相对 `Clip.offset`）。
//!
//! 为什么不存「上一步之后」的坐标：那样每插入一个操作，前面所有操作的语义
//! 都会跟着变，撤销之后更难对上。所有操作都指同一张原始素材，先合成映射表
//! 再一次性取样，谁先谁后只影响最终形状，不影响坐标含义。

use serde::{Deserialize, Serialize};

use crate::time::Frames;

/// 样本级增益的合法范围（dB）。与推子同一套上下限，避免两处口径打架。
pub const MIN_EDIT_GAIN_DB: f32 = -60.0;
pub const MAX_EDIT_GAIN_DB: f32 = 24.0;

/// 规范化的目标峰值上限：0 dBFS。再高就一定要削波，没有意义。
pub const MAX_NORMALIZE_DB: f32 = 0.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum EditOperation {
    /// 只保留素材 `[start, end)`，其余丢掉。
    Trim { start: Frames, end: Frames },
    /// 删掉素材 `[start, end)`，前后直接拼起来。
    Delete { start: Frames, end: Frames },
    /// 在素材第 `at` 帧处插入 `length` 帧静音。
    InsertSilence { at: Frames, length: Frames },
    /// 把素材 `[start, end)` 倒过来放。
    ///
    /// 反转发生在原始素材上，所以先删一段再反转也不会把坐标搅乱：被删掉的帧
    /// 只是不参与输出，剩下的帧仍按原来的先后次序倒排。
    Reverse { start: Frames, end: Frames },
    /// 整段增益（dB）。作用在编辑后的 PCM 上，与淡化、推子相乘。
    Gain { db: f32 },
    /// 把编辑后 PCM 的峰值提到 `target_db`，静音片段保持静音。
    ///
    /// 测量对象是**编辑之后**的内容：剪掉最响的一段再规范化，就不会被剪掉的
    /// 部分拉低电平。
    Normalize { target_db: f32 },
}
