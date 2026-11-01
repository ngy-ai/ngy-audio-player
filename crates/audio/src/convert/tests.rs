//! 转换里与「真正编码」无关的那部分：格式表、输出命名。

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::*;

fn source(name: &str, window: Option<TimeWindow>) -> Source {
    Source::new(
        PathBuf::from("D:/music/track.flac"),
        window,
        name.to_string(),
        Some(Duration::from_secs(10)),
    )
}

#[test]
fn every_format_has_a_distinct_extension() {
    let mut extensions: Vec<&str> = TargetFormat::ALL
        .iter()
        .map(|format| format.extension())
        .collect();
    extensions.sort_unstable();
    extensions.dedup();
    assert_eq!(extensions.len(), TargetFormat::ALL.len());
}

#[test]
fn every_format_has_a_distinct_label() {
    // 界面按 label 定位控件，重名会让用户和测试都分不清点的是哪一个。
    let mut labels: Vec<&str> = TargetFormat::ALL
        .iter()
        .map(|format| format.label())
        .collect();
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(labels.len(), TargetFormat::ALL.len());
}

#[test]
fn wav_is_the_only_format_whose_encoder_is_built_in() {
    for format in TargetFormat::ALL {
        assert_eq!(
            format.needs_ffmpeg(),
            format != TargetFormat::Wav,
            "{format:?} 的 ffmpeg 依赖判断不对"
        );
    }
    assert!(
        TargetFormat::Wav.available(),
        "WAV 用内置编码器，没有 ffmpeg 也必须可用"
    );
}

#[test]
fn output_name_comes_from_the_title() {
    let dir = Path::new("C:/out");
    let path = output_path(dir, &source("夜曲", None), TargetFormat::Mp3);
    assert_eq!(path, dir.join("夜曲.mp3"));
}

#[test]
fn illegal_characters_are_replaced() {
    let dir = Path::new("C:/out");
    let path = output_path(dir, &source("a/b:c*?", None), TargetFormat::Flac);
    assert_eq!(path, dir.join("a_b_c__.flac"));
}

#[test]
fn cue_segment_without_title_falls_back_to_its_start_time() {
    let window = TimeWindow {
        start: Duration::from_secs(125),
        end: Duration::from_secs(190),
    };
    let path = output_path(
        Path::new("C:/out"),
        &source("", Some(window)),
        TargetFormat::Wav,
    );
    assert_eq!(path, Path::new("C:/out").join("track - 2-05.wav"));
}

#[test]
fn existing_files_are_never_overwritten() {
    let dir = std::env::temp_dir().join(format!("ngy-convert-name-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    std::fs::write(dir.join("song.wav"), b"x").expect("写占位文件");

    let path = output_path(&dir, &source("song", None), TargetFormat::Wav);
    assert_eq!(path, dir.join("song (1).wav"));

    std::fs::write(&path, b"x").expect("写占位文件");
    let path = output_path(&dir, &source("song", None), TargetFormat::Wav);
    assert_eq!(path, dir.join("song (2).wav"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_names_get_a_fallback() {
    // 路径连文件名都没有（例如盘符根目录）：名字只能是保底值。
    let source = Source::new(PathBuf::from("/"), None, "", None);
    let path = output_path(Path::new("/out"), &source, TargetFormat::Ogg);
    assert_eq!(path, Path::new("/out").join("audio.ogg"));
}
