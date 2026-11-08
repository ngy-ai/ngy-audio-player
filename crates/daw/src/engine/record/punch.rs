//! 录音区间（punch）：只保留时间窗内的输入。
//!
//! 边界落在样本上才有意义，所以裁剪在写入之前做，而不是录完再剪文件：这样文件的
//! 第一帧就是区间开头，长度天然等于区间长度，不必回写 WAV 头。
//!
//! 输入样本按「读进来的顺序」编号，绝对位置 = 这一趟第一帧的工程帧 + 已经读了多少帧。
//! 采集缓冲与重采样带来的整体滞后由界面那一个延迟校准值统一承担，这里只负责把
//! 区间边界对齐到样本上。

use std::ops::Range;

use crate::time::Frames;

/// 录音区间（工程帧，左闭右开）。
///
/// 构造时就挡住空区间与反向区间：少一个「区间但录不到东西」的状态，
/// 调用方只用判断 `Option` 有没有值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Punch {
    start: Frames,
    end: Frames,
}

impl Punch {
    pub fn new(start: Frames, end: Frames) -> Option<Self> {
        (start < end).then_some(Self { start, end })
    }

    pub fn start(&self) -> Frames {
        self.start
    }

    pub fn end(&self) -> Frames {
        self.end
    }

    /// 区间长度。界面拿它和落盘帧数比对「有没有录缺」。
    pub fn frames(&self) -> Frames {
        self.end - self.start
    }
}

/// 把按时间顺序读进来的输入帧裁到区间里。
///
/// 一块输入可能整个落在区间外、压在边界上，或者跨过整个区间；所以每块都要
/// 重新算相对下标，不能只在开头跳一次。
pub struct PunchTrim {
    punch: Option<Punch>,
    /// 这一趟第一帧输入对应的工程帧。
    origin: Frames,
    /// 已经读进来多少帧（工程率）。
    elapsed: Frames,
    /// 第一帧真正写进文件的工程帧。
    first: Option<Frames>,
}

impl PunchTrim {
    pub fn new(punch: Option<Punch>, origin: Frames) -> Self {
        Self {
            punch,
            origin,
            elapsed: 0,
            first: None,
        }
    }

    /// 记下这一块，交回要写进文件的帧下标（相对本块，左闭右开）。
    ///
    /// 每次调用都推进游标，所以「读进来但不要」的样本也得经过这里，别在外面跳过。
    pub fn window(&mut self, frames: usize) -> Range<usize> {
        let origin = self.origin + self.elapsed;
        self.elapsed += frames as Frames;
        let Some(punch) = self.punch else {
            if frames > 0 && self.first.is_none() {
                self.first = Some(origin);
            }
            return 0..frames;
        };
        // 区间起点还在本块之后时跳过整块；已过终点时两头都夹到 0。
        let start = punch.start.saturating_sub(origin).min(frames as Frames) as usize;
        let end = punch.end.saturating_sub(origin).min(frames as Frames) as usize;
        if start < end && self.first.is_none() {
            self.first = Some(origin + start as Frames);
        }
        start..end
    }

    /// 第一帧写进文件的工程帧。整趟都没落进区间时是 `None`。
    pub fn first_frame(&self) -> Option<Frames> {
        self.first
    }

    /// 区间长度；没开区间录音时是 `None`（长度以播放头为准）。
    pub fn punch_frames(&self) -> Option<Frames> {
        self.punch.map(|punch| punch.frames())
    }
}

#[cfg(test)]
mod tests;
