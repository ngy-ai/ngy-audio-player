//! 解析、旁挂查找与当前行计算的单测；视图侧只测「换歌时会换歌词」。

use std::path::PathBuf;
use std::time::Duration;

use ngy_audio_engine::meta::TimeWindow;

use super::load::{decode_text, sidecar};
use super::parse::parse;
use super::types::{LyricLine, Lyrics};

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

    let lyrics = Lyrics::new(PathBuf::from("a.lrc"), lines);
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
    let lyrics = Lyrics::new(PathBuf::from("a.lrc"), lines);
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
    let mut lyrics = Lyrics::new(
        PathBuf::from("a.lrc"),
        parse("[00:01.00]一\n[00:03.00]二\n[00:05.00]三").expect("应当解析出歌词"),
    );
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
    assert_eq!(sidecar(&audio), Some(lrc.clone()));

    // 只有字幕时退到 .srt：两种格式都可以当歌词用。
    std::fs::remove_file(&lrc).expect("应当能删临时文件");
    let srt = dir.join("song.srt");
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:02,000\n词").expect("应当能写临时文件");
    assert_eq!(sidecar(&audio), Some(srt));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parses_srt_subtitles() {
    let text = "\u{feff}1\n\
                00:00:01,000 --> 00:00:04,000 X1:100 X2:200 Y1:100 Y2:200\n\
                第一句\n\
                <i>带标签</i>\n\
                \n\
                2\n\
                00:00:05.500 --> 00:00:08,000\n\
                第二句\n\
                \n\
                3\n\
                00:01:10,250 --> 00:01:12,000\n\
                {\\an8}第三句\n";
    let lines = parse(text).expect("应当解析出字幕");
    assert_eq!(
        lines,
        vec![
            line(1_000, "第一句\n带标签"),
            line(5_500, "第二句"),
            line(70_250, "第三句"),
        ]
    );

    let lyrics = Lyrics::new(PathBuf::from("a.srt"), lines);
    assert_eq!(lyrics.index_at(0.9), None, "第一块开始之前不高亮");
    assert_eq!(lyrics.index_at(2.0), Some(0));
    assert_eq!(lyrics.index_at(6.0), Some(1));
    assert_eq!(lyrics.index_at(80.0), Some(2));
}

#[test]
fn srt_blocks_without_blank_lines_are_split_by_the_next_timestamp() {
    let text = "1\n00:00:01,000 --> 00:00:02,000\n前\n\
                2\n00:00:03,000 --> 00:00:04,000\n后";
    let lines = parse(text).expect("应当解析出字幕");
    assert_eq!(lines, vec![line(1_000, "前"), line(3_000, "后")]);
}

#[test]
fn arrows_in_text_do_not_turn_lrc_into_srt() {
    let lines = parse("旁白 --> 继续\n[00:02.00]词").expect("LRC 仍要能解析");
    assert_eq!(lines, vec![line(2_000, "词")]);
}

#[test]
fn gbk_lyrics_are_decoded() {
    // “你好”的 GBK 编码，前面带一个时间戳。
    let bytes = b"[00:01.00]\xC4\xE3\xBA\xC3";
    let text = decode_text(bytes);
    assert_eq!(text, "[00:01.00]你好");
}
