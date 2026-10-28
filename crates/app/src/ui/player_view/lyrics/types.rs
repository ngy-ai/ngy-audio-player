//! 歌词的数据模型，以及「唱到第几句」的计算。

use std::path::PathBuf;
use std::time::Duration;

use ngy_audio_engine::meta::TimeWindow;

/// 一行歌词。`time` 为空表示整份歌词没有时间轴（纯文本），不做高亮。
#[derive(Clone, Debug, PartialEq)]
pub struct LyricLine {
    pub time: Option<Duration>,
    pub text: String,
}

/// 一份解析好的歌词。
pub struct Lyrics {
    /// 来源文件。界面上标出来，用户才知道歌词是从哪来的。
    path: PathBuf,
    lines: Vec<LyricLine>,
}

impl Lyrics {
    pub fn new(path: PathBuf, lines: Vec<LyricLine>) -> Self {
        Self { path, lines }
    }

    pub fn lines(&self) -> &[LyricLine] {
        &self.lines
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "歌词".into())
    }

    /// 当前该高亮哪一行：时间点不晚于播放位置的最后一行。
    ///
    /// 前奏（还没到第一句）与没有时间轴的歌词都返回 `None`。
    pub fn index_at(&self, position: f64) -> Option<usize> {
        if !position.is_finite() {
            return None;
        }
        let position = Duration::try_from_secs_f64(position.max(0.0)).ok()?;
        self.lines
            .iter()
            .rposition(|line| line.time.is_some_and(|time| time <= position))
    }

    /// 分轨（CUE）曲目：歌词按整轨时间轴写，裁到窗口内并把时间折算到这首的 0 起点。
    pub fn clip_to_window(&mut self, window: TimeWindow) {
        self.lines.retain_mut(|line| match line.time {
            Some(time) if time >= window.start && time < window.end => {
                line.time = Some(time - window.start);
                true
            }
            Some(_) => false,
            // 没有时间轴的行没法按窗口裁剪，原样保留。
            None => true,
        });
    }
}
