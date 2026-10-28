//! 歌词：读文件、解析时间轴（LRC / SRT），以及「现在唱到第几行」。
//!
//! 歌词只是展示信息：文件缺失、解析失败都不影响播放，所以这里所有错误都降级成
//! 「这首没有歌词」。解析是纯函数，放在视图模块里只是因为它只服务界面，
//! 音频内核不该知道歌词的存在。
//!
//! - `types` 是数据模型与当前行计算；`parse` 只碰文本；`load` 负责读文件与视图状态。

mod load;
mod parse;
mod types;

#[cfg(test)]
mod tests;

pub(super) use types::Lyrics;
// 只有视图测试需要拼一份歌词，正式代码里用不到这个类型。
#[cfg(test)]
pub(super) use types::LyricLine;
