//! 歌词文件的读取、旁挂查找，以及视图侧的加载时机。
//!
//! 切歌、手动挑选、异步读文件回来的顺序都在这里收口；界面只负责画。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::*;

use ngy_audio_engine::meta::{TimeWindow, TrackMeta};

use super::super::file_picker::focus_dialog;
use super::super::queue::track_key;
use super::super::view::PlayerView;
use super::parse::parse;
use super::types::Lyrics;

/// 手动加载歌词的对话框标题。重复点击时靠它把已经打开的窗口提到前台。
const LYRICS_DIALOG_TITLE: &str = "选择歌词文件";
/// 手动加载时接受的文件类型。
const LYRICS_FILTER: [&str; 2] = ["lrc", "srt"];

/// 音频旁边的同名歌词文件。`.lrc` 优先于 `.srt`：前者才是为歌词准备的格式。
///
/// 大小写不敏感的文件系统上小写就够了，Linux 上常见的全大写扩展名也试一次。
pub fn sidecar(audio: &Path) -> Option<PathBuf> {
    for extension in ["lrc", "LRC", "srt", "SRT"] {
        let candidate = audio.with_extension(extension);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 读一个歌词文件。编码不统一，先按 UTF-8 读，失败再按 GB18030（GBK 的超集）。
pub fn read_lyrics(path: &Path) -> Result<Lyrics, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("读取歌词文件失败：{error}"))?;
    let text = decode_text(&bytes);
    match parse(&text) {
        Some(lines) => Ok(Lyrics::new(path.to_path_buf(), lines)),
        None => Err(format!(
            "{} 里没有可识别的歌词",
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        )),
    }
}

pub fn decode_text(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.trim_start_matches('\u{feff}').to_string();
    }
    // `decode` 会先看 BOM：UTF-16 的歌词文件也能读，其余按 GB18030 解释。
    // 中文歌词里 GBK 编码比 UTF-8 还常见，读不出来就等于「歌词功能不存在」。
    let (text, _, _) = encoding_rs::GB18030.decode(bytes);
    text.trim_start_matches('\u{feff}').to_string()
}

impl PlayerView {
    /// 切歌时自动找同名歌词（`.lrc`，其次 `.srt`）。已经为这首曲目处理过
    /// （含手动加载）就什么都不做。
    pub(in crate::ui::player_view) fn open_lyrics(
        &mut self,
        track: &TrackMeta,
        cx: &mut Context<Self>,
    ) {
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

    pub(in crate::ui::player_view) fn clear_lyrics(&mut self) {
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

    /// 点歌词跳到那一句。不能 seek 时什么都不做，别让高亮虚跳一下。
    pub(in crate::ui::player_view) fn seek_to_lyric(
        &mut self,
        time: Duration,
        cx: &mut Context<Self>,
    ) {
        if self.seek_to(time.as_secs_f64(), cx) {
            // seek 的回报要等引擎；先把高亮和滚动落到位，点击才有即时反馈。
            // 用落位后的位置（末尾会被夹住），高亮才不会跳到引擎实际到不了的行。
            let position = self
                .snapshot
                .as_ref()
                .map_or(time.as_secs_f64(), |snapshot| snapshot.position);
            self.follow_lyrics(position);
        }
    }

    /// 高亮行跟着播放位置走。行没变就不动，避免每 80ms 触发一次滚动。
    pub(in crate::ui::player_view) fn follow_lyrics(&mut self, position: f64) {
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

    /// 「文件 → 加载歌词…」：给当前曲目手动挑一份歌词。
    pub(in crate::ui::player_view) fn pick_lyrics(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            .add_filter("歌词 / 字幕文件", &LYRICS_FILTER)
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
