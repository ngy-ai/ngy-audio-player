//! 桌面歌词写哪两行：跟着高亮行走，没词的时候拿曲名顶上。

use std::path::Path;
use std::time::Duration;

use ngy_audio_engine::meta::TrackMeta;

use super::super::lyrics::{LyricLine, Lyrics};
use super::config::{LyricAlign, Palette};
use super::view::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MAX_HEIGHT, MIN_WIDTH};
use super::window::{lines_for, size_or_default};

fn lyrics_of(lines: &[(u64, &str)]) -> Lyrics {
    Lyrics::new(
        "song.lrc".into(),
        lines
            .iter()
            .map(|(seconds, text)| LyricLine {
                time: Some(Duration::from_secs(*seconds)),
                text: (*text).to_string(),
            })
            .collect(),
    )
}

fn track(title: &str) -> TrackMeta {
    let mut meta = TrackMeta::placeholder(Path::new("a.flac"));
    meta.title = title.into();
    meta
}

#[test]
fn follows_the_highlighted_line() {
    let lyrics = lyrics_of(&[(2, "第一句"), (5, "第二句")]);
    assert_eq!(
        lines_for(Some(&lyrics), Some(0), Some(&track("歌名"))),
        ("第一句".to_string(), "第二句".to_string())
    );
}

#[test]
fn last_line_has_no_next() {
    let lyrics = lyrics_of(&[(2, "第一句"), (5, "第二句")]);
    assert_eq!(
        lines_for(Some(&lyrics), Some(1), None),
        ("第二句".to_string(), String::new())
    );
}

#[test]
fn intro_shows_the_first_line_as_next() {
    let lyrics = lyrics_of(&[(2, "第一句"), (5, "第二句")]);
    assert_eq!(
        lines_for(Some(&lyrics), None, None),
        (String::new(), "第一句".to_string())
    );
}

#[test]
fn blank_line_keeps_a_placeholder() {
    let lyrics = lyrics_of(&[(2, ""), (5, "第二句")]);
    assert_eq!(lines_for(Some(&lyrics), Some(0), None).0, "♪");
}

#[test]
fn config_keys_round_trip_and_reject_junk() {
    // 设置文件里存的是 key，读回来必须还是同一项。
    for align in LyricAlign::ALL {
        assert_eq!(LyricAlign::from_key(align.key()), Some(*align));
    }
    // 手改坏的、旧版本留下的值都当作没设过。
    assert_eq!(LyricAlign::from_key("斜着"), None);

    for palette in Palette::ALL {
        assert_eq!(Palette::from_key(palette.key()), Some(*palette));
    }
    assert_eq!(Palette::from_key("彩虹"), None);
}

#[test]
fn palette_keeps_the_next_line_dim() {
    // 下一句要比当前句暗，否则两行歌词抢注意力。
    for palette in Palette::ALL {
        let (current, next) = palette.colors();
        assert!(next.a < current.a, "{:?} 的下一句没有比当前句更暗", palette);
    }
}

#[test]
fn saved_size_falls_back_and_clamps() {
    // 没存过：用默认尺寸。
    let size = size_or_default(None, None);
    assert_eq!(f32::from(size.width), DEFAULT_WIDTH);
    assert_eq!(f32::from(size.height), DEFAULT_HEIGHT);

    // 设置文件被写坏了：还是默认尺寸，不该算出 NaN 或 0。
    let size = size_or_default(Some("宽"), Some(""));
    assert_eq!(f32::from(size.width), DEFAULT_WIDTH);
    assert_eq!(f32::from(size.height), DEFAULT_HEIGHT);

    // 超出允许范围：夹回上下限。
    let size = size_or_default(Some("10"), Some("9999"));
    assert_eq!(f32::from(size.width), MIN_WIDTH);
    assert_eq!(f32::from(size.height), MAX_HEIGHT);

    // 正常值原样沿用。
    let size = size_or_default(Some("640"), Some("140"));
    assert_eq!(f32::from(size.width), 640.0);
    assert_eq!(f32::from(size.height), 140.0);
}

#[test]
fn without_lyrics_the_title_stands_in() {
    assert_eq!(
        lines_for(None, None, Some(&track("歌名"))),
        ("歌名".to_string(), "暂无歌词".to_string())
    );
    // 空歌词（读到了文件但一行都没裁出来）同样按「没有歌词」处理。
    let empty = lyrics_of(&[]);
    assert_eq!(
        lines_for(Some(&empty), None, Some(&track("歌名"))).1,
        "暂无歌词"
    );
    assert_eq!(
        lines_for(None, None, None),
        ("未在播放".to_string(), String::new())
    );
}
