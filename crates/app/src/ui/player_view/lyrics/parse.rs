//! LRC / SRT 文本解析。纯函数：输入文件内容，输出带时间的歌词行。

use std::time::Duration;

use super::types::LyricLine;

/// 解析歌词文本：带 `-->` 的按 SRT 处理，其余按 LRC 处理。
///
/// 两种格式都可能被用户当成「歌词文件」下载，扩展名并不能完全说明内容是哪种，
/// 所以按内容判断。没有任何可用内容时返回 `None`。
pub fn parse(text: &str) -> Option<Vec<LyricLine>> {
    if looks_like_srt(text) {
        parse_srt(text)
    } else {
        parse_lrc(text)
    }
}

/// 解析 LRC 文本。兼容：
///
/// - 一行多个时间戳（重复的副歌）；
/// - `[mm:ss]` / `[mm:ss.x]` / `[mm:ss.xx]` / `[mm:ss.xxx]` / `[mm:ss:xx]`；
/// - `[offset:±ms]`（正数表示歌词提前出现）；
/// - 没有时间轴的纯文本：整份当排版好的歌词展示，不高亮。
fn parse_lrc(text: &str) -> Option<Vec<LyricLine>> {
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

/// 有没有 SRT 时间轴行。只看开头一部分：整份扫一遍没必要。
fn looks_like_srt(text: &str) -> bool {
    text.lines()
        .take(200)
        .any(|line| parse_srt_timing(line).is_some())
}

/// 解析 SRT 字幕：`序号 / 00:00:01,000 --> 00:00:04,000 / 文本`，块之间空行分隔。
///
/// 只取每块的开始时间——歌词面板是「一句一句高亮」，结束时间没有落点；
/// 一块里的多行文本并成一条，换行保留，整块一起高亮。`<i>` / `{\an8}`
/// 这类排版标签会被去掉，留着只会显示成乱码。
fn parse_srt(text: &str) -> Option<Vec<LyricLine>> {
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut block: Option<(Duration, Vec<String>)> = None;

    let finish = |block: &mut Option<(Duration, Vec<String>)>, lines: &mut Vec<LyricLine>| {
        let Some((time, text)) = block.take() else {
            return;
        };
        let text = text.join("\n");
        if !text.is_empty() {
            lines.push(LyricLine {
                time: Some(time),
                text,
            });
        }
    };

    let mut iter = text.lines().peekable();
    while let Some(raw) = iter.next() {
        let line = raw.trim_start_matches('\u{feff}').trim_end_matches('\r');
        if let Some(time) = parse_srt_timing(line) {
            // 有的文件块之间不留空行：新时间轴出现时把上一块收掉。
            finish(&mut block, &mut lines);
            block = Some((time, Vec::new()));
            continue;
        }
        let line = line.trim();
        if line.is_empty() {
            finish(&mut block, &mut lines);
            continue;
        }
        // 没有空行分隔时，下一块的序号会紧跟在上一块正文后面：纯数字且
        // 下一行是时间轴，那它就不是歌词。
        if block.is_some()
            && line.chars().all(|ch| ch.is_ascii_digit())
            && iter
                .peek()
                .is_some_and(|next| parse_srt_timing(next).is_some())
        {
            finish(&mut block, &mut lines);
            continue;
        }
        // 时间轴之前是序号（也可能是文件头的杂项），不进正文。
        if let Some((_, text)) = &mut block {
            let line = strip_markup(line);
            if !line.is_empty() {
                text.push(line);
            }
        }
    }
    finish(&mut block, &mut lines);

    if lines.is_empty() {
        return None;
    }
    lines.sort_by_key(|line| line.time);
    Some(lines)
}

/// 识别 `00:00:01,000 --> 00:00:04,000` 这类时间轴行，返回开始时间。
fn parse_srt_timing(line: &str) -> Option<Duration> {
    let (start, end) = line.split_once("-->")?;
    // 结束时间是「这一行确实像时间轴」的证据；有的文件在它后面还跟
    // `X1:… Y1:…` 这类位置信息，只取第一个词。
    let end = end.split_whitespace().next()?;
    parse_srt_timestamp(end)?;
    parse_srt_timestamp(start.trim())
}

/// 识别 `HH:MM:SS,mmm` / `HH:MM:SS.mmm`；也接受省略小时的 `MM:SS,mmm`。
fn parse_srt_timestamp(text: &str) -> Option<Duration> {
    let mut pieces = text.split(':');
    let first: u64 = pieces.next()?.trim().parse().ok()?;
    let second_text = pieces.next()?;
    let tail = pieces.next();
    if pieces.next().is_some() {
        return None;
    }
    let (hours, minutes, seconds_text) = match tail {
        Some(seconds) => (first, second_text.trim().parse().ok()?, seconds.trim()),
        None => (0, first, second_text.trim()),
    };
    if minutes >= 60 {
        return None;
    }
    let (seconds_text, fraction) = match seconds_text.split_once([',', '.']) {
        Some((seconds, fraction)) => (seconds.trim(), Some(fraction.trim())),
        None => (seconds_text, None),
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
        hours * 3_600_000 + minutes * 60_000 + seconds * 1000 + millis,
    ))
}

/// 去掉 `{\an8}` 与 `<i>` / `</font>` 这类排版标签，保留其余文字。
fn strip_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut skip: Option<char> = None;
    for ch in line.chars() {
        match skip {
            Some(open) => {
                if (open == '{' && ch == '}') || (open == '<' && ch == '>') {
                    skip = None;
                }
            }
            None => match ch {
                '{' => skip = Some('{'),
                '<' => skip = Some('<'),
                _ => out.push(ch),
            },
        }
    }
    out.trim().to_string()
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
