//! 循环录音的按圈折叠：把连续的一股输入样本切成「一圈一份 take」。
//!
//! 输入样本按「读进来的顺序」编号，绝对位置 = 这一趟第一帧的工程帧 + 已经读了多少帧。
//! 播放头在选区里绕圈，但输入流的绝对位置只增不减，所以一帧属于第几圈、圈内第几帧
//! 要从绝对位置折回去算：`圈内 = (绝对 - 区间开头) % 区间长度`。
//!
//! 折叠之后每一圈的样本在文件里**首尾相接**：一圈写完立刻接着写下一圈。于是多条 take
//! 可以共用一个文件，靠 `offset` 区分（第 k 圈的 offset = 前 k-1 圈的帧数之和）。
//! 这样切分完全发生在写盘之前，混音线程不必等文件收尾，圈与圈之间也就没有缝。
//!
//! 和 [`super::PunchTrim`] 的区别：punch 是「只留一段，之后都不要」，这里是「一段
//! 反复留」。两者不叠加——循环录音时区间由循环区间说了算，界面不会再传 punch。

use std::ops::Range;

use crate::time::Frames;

/// 一圈录下来的东西：在文件里的位置、在时间线上的位置、多少帧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lap {
    /// 本圈第一帧在文件里的下标。
    pub(crate) offset: Frames,
    /// 本圈第一帧对应的工程帧（时间线上放在哪儿）。
    pub(crate) start: Frames,
    pub(crate) frames: Frames,
}

/// 把按时间顺序读进来的输入帧按循环区间折成一圈一圈。
pub(crate) struct LapFold {
    /// 区间开头（工程帧）。
    start: Frames,
    /// 区间长度。
    span: Frames,
    /// 这一趟第一帧输入对应的工程帧。
    origin: Frames,
    /// 已经读进来多少帧，含被跳过的预卷。
    elapsed: Frames,
    /// 已经写进文件的帧数（等于各圈帧数之和）。
    written: Frames,
    /// 当前这一圈还剩多少帧就满。
    room: Frames,
    /// 当前这一圈已经写了多少帧。
    current: Frames,
    /// 当前这一圈第一帧的时间线位置。
    current_start: Frames,
    /// 已经收尾的圈。
    laps: Vec<Lap>,
}

impl LapFold {
    /// `origin` 是这一趟第一帧输入对应的工程帧。
    ///
    /// 从区间外按下录音时先走预卷，真正写进文件的第一帧正好落在区间开头，所以第一圈
    /// 是完整的一圈；从区间中间按下时第一圈从那儿开始，比一整圈短。
    pub(crate) fn new(start: Frames, end: Frames, origin: Frames) -> Option<Self> {
        let span = end.saturating_sub(start);
        if span == 0 {
            return None;
        }
        // 播放头在循环里不会跑到区间末尾之后；真到了（刚开循环就按录音之类）就按
        // 「从区间开头开始录」处理，宁可多留一帧，也不要算出负的圈内位置。
        let inside = origin > start && origin < end;
        let current_start = if inside { origin } else { start };
        // 从区间中间按下时第一圈只剩后半截：可写的额度就是「到区间末尾还剩多少」。
        let room = if inside { end - origin } else { span };
        Some(Self {
            start,
            span,
            origin,
            elapsed: 0,
            written: 0,
            room,
            current: 0,
            current_start,
            laps: Vec::new(),
        })
    }

    /// 记下这一块，交回要写进文件的帧下标（相对本块，左闭右开）。
    ///
    /// 预卷之后这块里的样本**全部**要留：折叠不会跳过任何中间样本，只跳最开始那段
    /// 还没进区间的。
    pub(crate) fn window(&mut self, frames: usize) -> Range<usize> {
        let absolute = self.origin + self.elapsed;
        let skip = self.start.saturating_sub(absolute).min(frames as Frames) as usize;
        self.elapsed += frames as Frames;
        skip..frames
    }

    /// 把这一块实际留下的帧数记进圈里。
    ///
    /// 必须紧跟 [`Self::window`] 调用，且传它交回的长度：一圈的边界可能正好落在
    /// 块中间，这里负责把这一块拆到前后两圈上。
    pub(crate) fn advance(&mut self, kept: usize) {
        let mut left = kept as Frames;
        while left > 0 {
            let take = left.min(self.room);
            self.current += take;
            self.written += take;
            self.room -= take;
            left -= take;
            if self.room == 0 {
                self.close_lap();
            }
        }
    }

    /// 到目前为止的圈。最后一圈还没录满时按已录长度交出来（用户中途停手）。
    pub(crate) fn laps(&self) -> Vec<Lap> {
        let mut laps = self.laps.clone();
        if self.current > 0 {
            laps.push(Lap {
                offset: self.written - self.current,
                start: self.current_start,
                frames: self.current,
            });
        }
        laps
    }

    fn close_lap(&mut self) {
        self.laps.push(Lap {
            offset: self.written - self.current,
            start: self.current_start,
            frames: self.current,
        });
        self.current = 0;
        self.current_start = self.start;
        self.room = self.span;
    }
}

#[cfg(test)]
mod tests;
