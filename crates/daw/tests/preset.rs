//! 导出预设的端到端验收：真写文件、真用本程序的响度表量回来。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ngy_audio_engine::decode;
use ngy_audio_engine::export::ExportFormat;
use ngy_audio_engine::loudness::Meter;
use ngy_daw::engine::{RenderOptions, RenderPreset, render};
use ngy_daw::project::{Clip, Project};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn temp_output(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ngy-daw-preset-it-{}-{name}", std::process::id()))
}

fn project() -> Option<Project> {
    let tone = sample("tone.wav")?;
    let mut project = Project::new("预设", RATE);
    let track = project.add_track("A");
    // 素材只有 1.2 秒，片段拉到 3 秒：尾部静音会被响度表的门限滤掉。
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 3));
    Some(project)
}

/// 用本程序自己的响度表量成品，口径和归一化时完全一致。
fn integrated_lufs(path: &Path) -> f32 {
    let mut meter = Meter::new(RATE);
    let mut decoder = decode::open(path, RATE).unwrap();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        for frame in chunk.chunks_exact(2) {
            meter.push(frame[0], frame[1]);
        }
    }
    meter.reading().integrated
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
fn streaming_and_podcast_hit_their_loudness_targets() {
    if !ExportFormat::Aac.available() || !ExportFormat::Mp3.available() {
        eprintln!("跳过：本机 ffmpeg 缺 aac 或 libmp3lame 编码器");
        return;
    }
    let Some(project) = project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let cancel = AtomicBool::new(false);

    let streaming = RenderPreset::Streaming.apply(RenderOptions::default());
    let aac = temp_output("streaming.aac");
    render(&project, None, &aac, streaming, &cancel, |_| {}).unwrap();
    let measured = integrated_lufs(&aac);
    assert!(
        (measured - -14.0).abs() < 1.0,
        "流媒体预设应到 -14 LUFS，实测 {measured:.2}"
    );

    let podcast = RenderPreset::Podcast.apply(RenderOptions::default());
    let mp3 = temp_output("podcast.mp3");
    render(&project, None, &mp3, podcast, &cancel, |_| {}).unwrap();
    let measured = integrated_lufs(&mp3);
    assert!(
        (measured - -16.0).abs() < 1.0,
        "播客预设应到 -16 LUFS，实测 {measured:.2}"
    );

    let _ = std::fs::remove_file(aac);
    let _ = std::fs::remove_file(mp3);
}

#[test]
fn cd_preset_writes_44100_16bit_stereo_with_the_right_peak() {
    let Some(project) = project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("cd.wav");
    let options = RenderPreset::Cd.apply(RenderOptions::default());
    render(
        &project,
        None,
        &output,
        options,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    // 直接读标准 44 字节 WAV 头，不依赖解码器的重采样。
    let bytes = std::fs::read(&output).unwrap();
    assert_eq!(
        u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
        44_100,
        "CD 预设应输出 44.1 kHz"
    );
    assert_eq!(
        u16::from_le_bytes(bytes[22..24].try_into().unwrap()),
        2,
        "CD 预设应是立体声"
    );
    assert_eq!(
        u16::from_le_bytes(bytes[34..36].try_into().unwrap()),
        16,
        "CD 预设应是 16 bit"
    );

    let samples = decode_all(&output);
    let peak = samples
        .iter()
        .fold(0.0f32, |peak, value| peak.max(value.abs()));
    let peak_db = 20.0 * peak.log10();
    assert!(
        (peak_db - -9.0).abs() < 0.5,
        "CD 预设峰值应约 -9 dBFS，实测 {peak_db:.2}"
    );

    let _ = std::fs::remove_file(output);
}

#[test]
fn applying_a_preset_never_touches_the_project() {
    let Some(project) = project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let before = serde_json::to_string(&project).unwrap();
    let _ = RenderPreset::Streaming.apply(RenderOptions::default());
    let _ = RenderPreset::Cd.apply(RenderOptions::default());
    assert_eq!(
        serde_json::to_string(&project).unwrap(),
        before,
        "预设不该改动工程里的任何字段"
    );
}
