//! LRC 歌词：读文件、解析时间轴，以及「现在唱到第几行」。
//!
//! 歌词只是展示信息：文件缺失、解析失败都不影响播放，所以这里所有错误都降级成
//! 「这首没有歌词」。解析是纯函数，放在视图模块里只是因为它只服务界面，
//! 音频内核不该知道歌词的存在。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::*;

use ngy_audio_engine::meta::{TimeWindow, TrackMeta};

use super::file_picker::focus_dialog;
use super::queue::track_key;
use super::view::PlayerView;

/// 手动加载歌词的对话框标题。重复点击时靠它把已经打开的窗口提到前台。
const LYRICS_DIALOG_TITLE: &str = "选择歌词文件";

/// 一行歌词。`time` 为空表示整份歌词没有时间轴（纯文本），不做高亮。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LyricLine {
    pub(super) time: Option<Duration>,
    pub(super) text: String,
}

/// 一份解析好的歌词。
pub(super) struct Lyrics {
    /// 来源文件。界面上标出来，用户才知道歌词是从哪来的。
    path: PathBuf,
    lines: Vec<LyricLine>,
}

impl Lyrics {
    pub(super) fn lines(&self) -> &[LyricLine] {
        &self.lines
    }

    pub(super) fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub(super) fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "歌词".into())
    }

    /// 当前该高亮哪一行：时间点不晚于播放位置的最后一行。
    ///
    /// 前奏（还没到第一句）与没有时间轴的歌词都返回 `None`。
    pub(super) fn index_at(&self, position: f64) -> Option<usize> {
        if !position.is_finite() {
            return None;
        }
        let position = Duration::try_from_secs_f64(position.max(0.0)).ok()?;
        self.lines
            .iter()
            .rposition(|line| line.time.is_some_and(|time| time <= position))
    }

    /// 分轨（CUE）曲目：歌词按整轨时间轴写，裁到窗口内并把时间折算到这首的 0 起点。
    pub(super) fn clip_to_window(&mut self, window: TimeWindow) {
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

/// 读一个歌词文件。编码不统一，先按 UTF-8 读，失败再按 GB18030（GBK 的超集）。
pub(super) fn read_lyrics(path: &Path) -> Result<Lyrics, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("读取歌词文件失败：{error}"))?;
    let text = decode_text(&bytes);
    match parse(&text) {
        Some(lines) => Ok(Lyrics {
            path: path.to_path_buf(),
            lines,
        }),
        None => Err(format!(
            "{} 里没有可识别的歌词",
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        )),
    }
}

/// 音频旁边的同名歌词文件。大小写不敏感的文件系统上 `.lrc` 就够，
/// Linux 上常见的全大写扩展名也试一次。
pub(super) fn sidecar(audio: &Path) -> Option<PathBuf> {
    for extension in ["lrc", "LRC"] {
        let candidate = audio.with_extension(extension);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn decode_text(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.trim_start_matches('\u{feff}').to_string();
    }
    // `decode` 会先看 BOM：UTF-16 的歌词文件也能读，其余按 GB18030 解释。
    // 中文歌词里 GBK 编码比 UTF-8 还常见，读不出来就等于「歌词功能不存在」。
    let (text, _, _) = encoding_rs::GB18030.decode(bytes);
    text.trim_start_matches('\u{feff}').to_string()
}

/// 解析 LRC 文本。兼容：
///
/// - 一行多个时间戳（重复的副歌）；
/// - `[mm:ss]` / `[mm:ss.x]` / `[mm:ss.xx]` / `[mm:ss.xxx]` / `[mm:ss:xx]`；
/// - `[offset:±ms]`（正数表示歌词提前出现）；
/// - 没有时间轴的纯文本：整份当排版好的歌词展示，不高亮。
///
/// 没有任何可用内容时返回 `None`。
pub(super) fn parse(text: &str) -> Option<Vec<LyricLine>> {
    let mut timed: Vec<LyricLine> = Vec::new();
    let mut plain: Vec<LyricLine> = Vec::new();
    let mut offset_ms: i64 = 0;

    for raw in text.lines() {
        // BOM 只会出现在第一行；CRLF 文件里 `lines()` 还会留下 `\r`。
        let line = raw.trim_start_matches('\u{feff}').trim_end_matches('\r');
        let mut rest = line.trim();
        if rest.is_empty() {
            continue;
        }

        let mut times = Vec::new();
        while let Some((inner, tail)) = take_bracket(rest) {
            if let Some(time) = parse_timestamp(inner) {
                times.push(time);
                rest = tail.trim_start();
            } else if let Some((key, value)) = parse_tag(inner) {
                if key.eq_ignore_ascii_case("offset")
                    && let Ok(value) = value.trim().parse::<i64>()
                {
                    offset_ms = value;
                }
                // 其余标签（ti / ar / al / by …）只是文件头信息，界面用不上。
                rest = tail.trim_start();
            } else {
                // 不是标签的方括号属于正文，别把它当标签吃掉。
                break;
            }
        }

        let content = rest.trim().to_string();
        if times.is_empty() {
            // 只有标签、没有正文的行（`[ti:…]`）不算歌词。
            if !content.is_empty() {
                plain.push(LyricLine {
                    time: None,
                    text: content,
                });
            }
        } else {
            // 时间戳后可以为空：那是间奏的空行，保留下来占位。
            for time in times {
                timed.push(LyricLine {
                    time: Some(time),
                    text: content.clone(),
                });
            }
        }
    }

    if !timed.is_empty() {
        // 有带时间轴的行时，纯文本行视为杂项丢掉；排序放在偏移之前，
        // 整体平移不改变相对顺序。
        timed.sort_by_key(|line| line.time);
        for line in &mut timed {
            if let Some(time) = line.time {
                line.time = Some(shift(time, offset_ms));
            }
        }
        Some(timed)
    } else if !plain.is_empty() {
        Some(plain)
    } else {
        None
    }
}

/// 取出行首的一个 `[..]`：返回括号里的内容与剩下的文本。
fn take_bracket(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix('[')?;
    rest.split_once(']')
}

/// 识别 `[mm:ss(.xx)]`。
fn parse_timestamp(inner: &str) -> Option<Duration> {
    let mut pieces = inner.split(':');
    let minutes: u64 = pieces.next()?.trim().parse().ok()?;
    let seconds_text = pieces.next()?.trim();
    let tail = pieces.next().map(str::trim);
    if pieces.next().is_some() {
        return None;
    }
    // `[mm:ss:xx]` 的第三段是百分秒；`[mm:ss.xx]` 则在第二段里点号分隔。
    let (seconds_text, fraction) = match tail {
        Some(fraction) => (seconds_text, Some(fraction)),
        None => match seconds_text.split_once(['.', ',']) {
            Some((seconds, fraction)) => (seconds.trim(), Some(fraction.trim())),
            None => (seconds_text, None),
        },
    };
    let seconds: u64 = seconds_text.parse().ok()?;
    if seconds >= 60 {
        return None;
    }
    let millis = match fraction {
        Some(fraction) => parse_fraction_millis(fraction)?,
        None => 0,
    };
    Some(Duration::from_millis(
        minutes * 60_000 + seconds * 1000 + millis,
    ))
}

/// 小数部分按位数解释：`5` → 500ms，`50` → 500ms，`500` → 500ms。
fn parse_fraction_millis(text: &str) -> Option<u64> {
    let digits: String = text.chars().filter(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let value: u64 = digits.parse().ok()?;
    Some(match digits.len() {
        1 => value * 100,
        2 => value * 10,
        3 => value,
        len => value / 10u64.checked_pow(len as u32 - 3)?,
    })
}

/// `[key:value]` 形式的头部标签。key 只认纯字母，避免把时间戳当成标签。
fn parse_tag(inner: &str) -> Option<(&str, &str)> {
    let (key, value) = inner.split_once(':')?;
    let key = key.trim();
    if key.is_empty() || !key.chars().all(|ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    Some((key, value))
}

/// `[offset:]` 为正表示歌词应当更早出现（LRC 规范里的「shifts time up」）。
fn shift(time: Duration, offset_ms: i64) -> Duration {
    if offset_ms >= 0 {
        time.saturating_sub(Duration::from_millis(offset_ms as u64))
    } else {
        time + Duration::from_millis(offset_ms.unsigned_abs())
    }
}

impl PlayerView {
    /// 切歌时自动找同名 `.lrc`。已经为这首曲目处理过（含手动加载）就什么都不做。
    pub(super) fn open_lyrics(&mut self, track: &TrackMeta, cx: &mut Context<Self>) {
        let key = track_key(track);
        if self.lyrics_for.as_deref() == Some(key.as_str()) {
            return;
        }
        self.clear_lyrics();
        // 先记下键：没有旁挂文件时下一 tick 不必再查一次。
        self.lyrics_for = Some(key.clone());

        let Some(path) = sidecar(&track.path) else {
            cx.notify();
            return;
        };
        self.lyrics_seq = self.lyrics_seq.wrapping_add(1);
        let seq = self.lyrics_seq;
        let window = track.window;
        let task = cx
            .background_executor()
            .spawn(async move { read_lyrics(&path) });
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            let _ = this.update(cx, |this, cx| {
                // 读文件期间说不定已经换歌 / 手动换了另一份：过期的结果直接丢。
                if this.lyrics_seq != seq {
                    return;
                }
                match loaded {
                    Ok(lyrics) => {
                        this.apply_lyrics(key, window, lyrics, cx);
                    }
                    Err(error) => eprintln!("[lyrics] {error}"),
                }
            });
        })
        .detach();
    }

    pub(super) fn clear_lyrics(&mut self) {
        self.lyrics = None;
        self.lyrics_for = None;
        self.lyric_line = None;
    }

    /// 把读到的歌词挂到当前曲目上。`key` 对不上说明已经切歌，宁可不要也不贴错。
    fn apply_lyrics(
        &mut self,
        key: String,
        window: Option<TimeWindow>,
        mut lyrics: Lyrics,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(track) = &self.playing else {
            return false;
        };
        if track_key(track) != key {
            return false;
        }
        if let Some(window) = window {
            lyrics.clip_to_window(window);
        }
        self.lyrics_for = Some(key);
        if lyrics.is_empty() {
            // 分轨裁完之后可能一行都不剩：仍然算「处理过」，别每 tick 再读一次文件。
            self.lyrics = None;
            self.lyric_line = None;
            cx.notify();
            return true;
        }
        self.lyrics = Some(lyrics);
        let position = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.position)
            .unwrap_or(0.0);
        self.follow_lyrics(position);
        cx.notify();
        true
    }

    /// 高亮行跟着播放位置走。行没变就不动，避免每 80ms 触发一次滚动。
    pub(super) fn follow_lyrics(&mut self, position: f64) {
        let line = self
            .lyrics
            .as_ref()
            .and_then(|lyrics| lyrics.index_at(position));
        if line == self.lyric_line {
            return;
        }
        self.lyric_line = line;
        if let Some(line) = line {
            self.lyrics_scroll.scroll_to_item(line);
        }
    }

    /// 「文件 → 加载歌词…」：给当前曲目手动挑一份 `.lrc`。
    pub(super) fn pick_lyrics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(track) = self.playing.clone() else {
            self.notice = Some(("先播放一首曲目，再加载歌词".into(), Instant::now()));
            cx.notify();
            return;
        };
        if let Some(title) = self.dialog_open {
            focus_dialog(title);
            return;
        }
        self.dialog_open = Some(LYRICS_DIALOG_TITLE);
        let dialog = rfd::FileDialog::new()
            .add_filter("歌词文件", &["lrc"])
            .set_title(LYRICS_DIALOG_TITLE)
            .set_parent(window);
        // 对话框开着的时候如果切了歌，挑选结果就不属于这首了。
        let seq = self.lyrics_seq;
        let task = cx.background_executor().spawn(async move {
            let path = dialog.pick_file()?;
            Some(read_lyrics(&path))
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = task.await;
            let _ = this.update_in(cx, |this, _window, cx| {
                this.dialog_open = None;
                if this.lyrics_seq != seq {
                    return;
                }
                match picked {
                    None => {}
                    Some(Ok(lyrics)) => {
                        let name = lyrics.file_name();
                        if this.apply_lyrics(track_key(&track), track.window, lyrics, cx) {
                            let text = if this.lyrics.is_some() {
                                format!("已加载歌词：{name}")
                            } else {
                                format!("{name} 里没有这首曲目时间范围内的歌词")
                            };
                            this.notice = Some((text, Instant::now()));
                            cx.notify();
                        }
                    }
                    Some(Err(error)) => {
                        this.notice = Some((error, Instant::now()));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    // `use gpui_kit::*` 把它的属性宏 `test` 也带了进来，会盖掉 std 的 `#[test]`。
    use core::prelude::v1::test;

    use super::*;

    fn line(time: u64, text: &str) -> LyricLine {
        LyricLine {
            time: Some(Duration::from_millis(time)),
            text: text.into(),
        }
    }

    #[test]
    fn parses_timestamps_and_picks_the_current_line() {
        let lines = parse("[ti:测试]\n[00:01.00]第一句\n[00:03.50][00:05.00]重复的副歌\n")
            .expect("应当解析出歌词");
        assert_eq!(
            lines,
            vec![
                line(1_000, "第一句"),
                line(3_500, "重复的副歌"),
                line(5_000, "重复的副歌"),
            ]
        );

        let lyrics = Lyrics {
            path: PathBuf::from("a.lrc"),
            lines,
        };
        assert_eq!(lyrics.index_at(0.5), None, "前奏不指向任何一句");
        assert_eq!(lyrics.index_at(1.0), Some(0));
        assert_eq!(lyrics.index_at(4.9), Some(1));
        assert_eq!(lyrics.index_at(30.0), Some(2));
    }

    #[test]
    fn unsorted_and_empty_timestamped_lines_are_kept_in_order() {
        let lines = parse("[00:05.00]B\n[00:01.00]A\n[00:03.00]\n").expect("应当解析出歌词");
        assert_eq!(lines[0], line(1_000, "A"));
        assert_eq!(lines[1], line(3_000, ""));
        assert_eq!(lines[2], line(5_000, "B"));
    }

    #[test]
    fn supports_all_fraction_widths_and_the_colon_form() {
        for text in ["[00:01.5]a", "[00:01.50]a", "[00:01.500]a", "[00:01:50]a"] {
            let lines = parse(text).expect("应当解析出歌词");
            assert_eq!(lines[0].time, Some(Duration::from_millis(1_500)), "{text}");
        }
    }

    #[test]
    fn offset_shifts_timed_lines() {
        let earlier = parse("[offset:500]\n[00:10.00]词").expect("应当解析出歌词");
        assert_eq!(earlier[0].time, Some(Duration::from_millis(9_500)));

        let later = parse("[offset:-500]\n[00:10.00]词").expect("应当解析出歌词");
        assert_eq!(later[0].time, Some(Duration::from_millis(10_500)));

        // 提前量超过第一句的时间点也不能回绕成很大的数。
        let clamped = parse("[offset:99999]\n[00:01.00]词").expect("应当解析出歌词");
        assert_eq!(clamped[0].time, Some(Duration::ZERO));
    }

    #[test]
    fn plain_text_without_timestamps_is_unsynced() {
        let lines = parse("第一段\n第二段\n").expect("应当解析出歌词");
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|line| line.time.is_none()));
        let lyrics = Lyrics {
            path: PathBuf::from("a.lrc"),
            lines,
        };
        assert_eq!(lyrics.index_at(10.0), None, "没有时间轴就不高亮");
    }

    #[test]
    fn junk_lines_are_dropped_and_empty_input_is_none() {
        assert!(parse("   \n[ti:只有标签]\n").is_none());
        assert!(parse("").is_none());
        let lines = parse("[00:99.00]秒数越界\n[00:02.00]正常\n").expect("仍有一行可用");
        assert_eq!(lines, vec![line(2_000, "正常")]);
    }

    #[test]
    fn cue_window_crops_lines_and_rebases_time() {
        let mut lyrics = Lyrics {
            path: PathBuf::from("a.lrc"),
            lines: parse("[00:01.00]一\n[00:03.00]二\n[00:05.00]三").expect("应当解析出歌词"),
        };
        lyrics.clip_to_window(TimeWindow {
            start: Duration::from_secs(2),
            end: Duration::from_secs(4),
        });
        assert_eq!(lyrics.lines(), &[line(1_000, "二")]);
    }

    #[test]
    fn sidecar_prefers_the_same_stem() {
        let dir = std::env::temp_dir().join(format!("ngy-lyrics-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("应当能建临时目录");
        let audio = dir.join("song.flac");
        assert!(sidecar(&audio).is_none(), "没有歌词文件就不该返回路径");

        let lrc = dir.join("song.lrc");
        std::fs::write(&lrc, "[00:01.00]词").expect("应当能写临时文件");
        assert_eq!(sidecar(&audio), Some(lrc));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gbk_lyrics_are_decoded() {
        // “你好”的 GBK 编码，前面带一个时间戳。
        let bytes = b"[00:01.00]\xC4\xE3\xBA\xC3";
        let text = decode_text(bytes);
        assert_eq!(text, "[00:01.00]你好");
    }
}
