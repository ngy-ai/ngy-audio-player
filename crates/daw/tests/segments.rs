//! 分段导出的端到端用例：真实解码、混音、写盘，检查段长与切点。
//!
//! 段的规划、重名去重在 `engine/segments.rs` 的单测里；这里验证拼起来之后还对。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use ngy_audio_engine::decode;
use ngy_audio_engine::export::{BitDepth, ExportFormat};
use ngy_daw::engine::{Dither, Normalize, SegmentOptions, render_samples, render_segments};
use ngy_daw::project::{Clip, Project};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn temp_dir(tag: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("ngy-daw-segments-it-{}-{tag}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn book(names: [&str; 3]) -> Option<Project> {
    let tone = sample("tone.wav")?;
    let mut project = Project::new("有声书", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 3));
    for (index, name) in names.iter().enumerate() {
        let position = [RATE as u64 / 2, RATE as u64, RATE as u64 * 2][index];
        project.add_marker(position, *name);
    }
    Some(project)
}

fn options() -> SegmentOptions {
    SegmentOptions {
        format: ExportFormat::Wav,
        depth: BitDepth::Bits16,
        dither: Dither::Off,
        bitrate_kbps: 192,
        normalize: Normalize::Off,
        include_head: false,
    }
}

/// 从标准 44 字节 WAV 头里算出帧数：data 长度 ÷ 一帧的字节数。
fn wav_frames(path: &Path) -> u64 {
    let bytes = fs::read(path).unwrap();
    let data_len = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as u64;
    let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap()) as u64;
    let bits = u16::from_le_bytes(bytes[34..36].try_into().unwrap()) as u64;
    data_len / (channels * bits / 8)
}

fn decode_all(path: &Path) -> Vec<f32> {
    let mut decoder = decode::open(path, RATE).unwrap();
    let mut out = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        out.extend_from_slice(&chunk);
    }
    out
}

#[test]
fn three_markers_export_three_segments_of_the_right_length() {
    let Some(project) = book(["第一章", "第二章", "第三章"]) else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let directory = temp_dir("three");
    let files = render_segments(
        &project,
        &directory,
        options(),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert_eq!(files.len(), 3, "3 个标记应当导出 3 段");
    let total: u64 = files.iter().map(|path| wav_frames(path)).sum();
    assert_eq!(
        total,
        project.length() - RATE as u64 / 2,
        "总长应当等于丢弃头部后的中间区间之和"
    );
    for path in &files {
        assert!(path.is_file(), "分段文件应当真的落盘：{}", path.display());
    }
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn duplicate_marker_names_do_not_overwrite_each_other() {
    let Some(project) = book(["章", "章", "章"]) else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let directory = temp_dir("dup");
    let files = render_segments(
        &project,
        &directory,
        options(),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let names: Vec<String> = files
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["章.wav", "章_2.wav", "章_3.wav"]);
    for path in &files {
        assert!(path.is_file(), "重名段不能互相覆盖：{}", path.display());
    }
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn wav_slices_join_back_up_on_frame_boundaries() {
    let Some(project) = book(["A", "B", "C"]) else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let directory = temp_dir("align");
    let whole = render_samples(&project, None, &AtomicBool::new(false)).unwrap();
    let files = render_segments(
        &project,
        &directory,
        options(),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let mut joined = Vec::new();
    for path in &files {
        joined.extend_from_slice(&decode_all(path));
    }
    // 头部没导出，所以从第一个标记处开始比；2 声道交错，帧号 ×2。
    let expected = &whole[(RATE as usize / 2) * 2..];
    assert_eq!(joined.len(), expected.len(), "切点应当正好落在帧边界上");
    // 关了抖动，剩下的差只有一次 16 bit 量化。
    let worst = joined
        .iter()
        .zip(expected)
        .fold(0.0f32, |worst, (actual, ideal)| {
            worst.max((actual - ideal).abs())
        });
    assert!(worst < 1e-4, "切片与整条混音对不上：最大偏差 {worst}");
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn cancel_removes_every_generated_segment() {
    let Some(project) = book(["A", "B", "C"]) else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let directory = temp_dir("cancel");
    let cancel = AtomicBool::new(false);
    // 第一段写完（进度 0.8 + 1/3×0.2）之后才按下取消，
    // 这样才能验到「已经生成的文件」也被清掉。
    let result = render_segments(&project, &directory, options(), &cancel, |value| {
        if value > 0.85 {
            cancel.store(true, Ordering::Relaxed);
        }
    });

    assert!(result.is_err(), "取消应当让导出失败");
    let left = fs::read_dir(&directory).unwrap().count();
    assert_eq!(left, 0, "取消后目录里不该留下任何分段文件");
    let _ = fs::remove_dir_all(&directory);
}
