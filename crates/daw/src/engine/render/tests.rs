//! 离线渲染的单元测试：单块行为、长度、进度、取消、位深与归一化。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ngy_audio_engine::decode;
use ngy_audio_engine::export::BitDepth;
use ngy_audio_engine::loudness::Meter;

use super::{Dither, Normalize, RenderOptions, render, render_wav};
use crate::project::{Clip, Project};

const RATE: u32 = 48_000;

#[test]
fn dither_rotation_covers_three_states() {
    assert_eq!(Dither::Auto.next(), Dither::Always);
    assert_eq!(Dither::Always.next(), Dither::Off);
    assert_eq!(Dither::Off.next(), Dither::Auto);
}

#[test]
fn auto_dither_only_touches_16_bit() {
    assert!(Dither::Auto.enabled_for(BitDepth::Bits16));
    assert!(!Dither::Auto.enabled_for(BitDepth::Bits24));
    assert!(Dither::Always.enabled_for(BitDepth::Bits24));
    assert!(!Dither::Off.enabled_for(BitDepth::Bits16));
}

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn temp_output(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ngy-daw-render-{}-{tag}.wav", std::process::id()))
}

fn one_second_project() -> Option<Project> {
    let source = sample("tone.wav")?;
    let mut project = Project::new("渲染", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));
    Some(project)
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
fn renders_project_length_worth_of_audio() {
    let Some(project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("basic");
    render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).unwrap();

    let samples = decode_all(&output);
    // 工程长度多少就写多少：末尾不补静音，也不多截一段。
    assert_eq!(samples.len() / 2, RATE as usize, "导出长度应等于工程长度");
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    assert!(peak > 0.01, "导出的文件是静音的，峰值 {peak}");
    let _ = std::fs::remove_file(&output);
}

#[test]
fn progress_runs_to_one() {
    let Some(project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("progress");
    let seen = std::cell::Cell::new(0.0f32);
    render_wav(&project, None, &output, &AtomicBool::new(false), |value| {
        assert!(value >= seen.get(), "进度不该倒退：{value}");
        seen.set(value);
    })
    .unwrap();
    assert!((seen.get() - 1.0).abs() < f32::EPSILON, "最后应当是 1.0");
    let _ = std::fs::remove_file(&output);
}

#[test]
fn cancel_leaves_no_partial_file() {
    let Some(project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("cancel");
    let cancel = AtomicBool::new(true);
    assert!(render_wav(&project, None, &output, &cancel, |_| {}).is_err());
    assert!(!output.exists(), "取消后不该留下半截文件");
}

#[test]
fn range_limits_what_gets_written() {
    let Some(project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("range");
    // 0.25–0.75 秒：导出 0.5 秒，起点之后的内容才对。
    let range = (RATE as u64 / 4, RATE as u64 * 3 / 4);
    render_wav(
        &project,
        Some(range),
        &output,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let samples = decode_all(&output);
    assert_eq!(samples.len() / 2, RATE as usize / 2, "只该导出选区长度");
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    assert!(peak > 0.01, "选区里应当有声音");
    let _ = std::fs::remove_file(&output);
}

#[test]
fn range_past_the_end_is_clamped() {
    let Some(project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("clamp");
    let range = (0, RATE as u64 * 10);
    render_wav(
        &project,
        Some(range),
        &output,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let samples = decode_all(&output);
    assert_eq!(samples.len() / 2, RATE as usize, "超出工程长度的部分要截掉");
    let _ = std::fs::remove_file(&output);
}

#[test]
fn over_four_gigabytes_is_rejected_before_rendering() {
    let mut project = Project::new("超长", RATE);
    let track = project.add_track("A");
    // 7 小时 @ 48 kHz 立体声 16 bit 约 4.8 GB，超过 RIFF 能表示的 4 GB。
    let frames = RATE as u64 * 3600 * 7;
    project.add_clip(track, Clip::new("missing.wav".into(), 0, frames));

    let output = temp_output("huge");
    let error = render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("4 GB"), "错误信息要说明上限：{text}");
    assert!(!output.exists(), "预检失败不该建文件");
}

#[test]
fn normalize_lifts_the_peak_to_the_target() {
    let Some(project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("normalize");
    let options = RenderOptions {
        normalize: Normalize::Peak { target_db: -3.0 },
        ..Default::default()
    };
    render(
        &project,
        None,
        &output,
        options,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let samples = decode_all(&output);
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let peak_db = 20.0 * peak.max(1e-6).log10();
    assert!(
        (peak_db - -3.0).abs() < 0.2,
        "归一化后峰值应约 -3 dBFS，实际 {peak_db}"
    );
    let _ = std::fs::remove_file(&output);
}

#[test]
fn loudness_normalization_hits_the_target() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    // 3 秒片段（素材只有 1.2 秒，剩下的静音会被响度表的门限滤掉）。
    let mut project = Project::new("响度", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 3));

    let output = temp_output("loudness");
    let options = RenderOptions {
        normalize: Normalize::Loudness { target_lufs: -20.0 },
        ..Default::default()
    };
    render(
        &project,
        None,
        &output,
        options,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    // 用同一套响度表去量导出结果：测量口径一致，剩下的差就是归一化的误差。
    let samples = decode_all(&output);
    let mut meter = Meter::new(RATE);
    for frame in samples.chunks_exact(2) {
        meter.push(frame[0], frame[1]);
    }
    let integrated = meter.reading().integrated;
    assert!(
        (integrated - -20.0).abs() < 0.5,
        "积分响度应约 -20 LUFS，实际 {integrated}"
    );
    let _ = std::fs::remove_file(&output);
}

#[test]
fn twenty_four_bit_wav_has_the_right_header() {
    let Some(project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = temp_output("24bit");
    let options = RenderOptions {
        depth: BitDepth::Bits24,
        ..Default::default()
    };
    render(
        &project,
        None,
        &output,
        options,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let bytes = std::fs::read(&output).unwrap();
    // 44 字节头 + 每帧 2 声道 × 3 字节。
    assert_eq!(bytes.len() as u64, 44 + RATE as u64 * 6);
    assert_eq!(
        u16::from_le_bytes([bytes[32], bytes[33]]),
        6,
        "头里的块对齐应当是 6 字节"
    );
    assert_eq!(
        u16::from_le_bytes([bytes[34], bytes[35]]),
        24,
        "头里的位深应当是 24"
    );

    let samples = decode_all(&output);
    assert_eq!(samples.len() / 2, RATE as usize, "24 bit 也要能解回整段");
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    assert!(peak > 0.01, "24 bit 导出的文件不该是静音");
    let _ = std::fs::remove_file(&output);
}

#[test]
fn empty_project_is_an_error_and_writes_nothing() {
    let project = Project::new("空", RATE);
    let output = temp_output("empty");
    assert!(render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).is_err());
    assert!(!output.exists());
}
