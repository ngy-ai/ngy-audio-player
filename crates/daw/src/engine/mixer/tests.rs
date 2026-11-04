//! 混音器的单元测试：块级推进、重建判定、片段淡化系数。

use std::path::Path;

use crate::engine::BLOCK_FRAMES;
use crate::project::{Clip, Project};

use super::clip::ClipStream;
use super::mixdown::{Mixer, soft_limit};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<std::path::PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

#[test]
fn empty_project_mixes_silence() {
    let project = Project::new("空", RATE);
    let mut mixer = Mixer::new(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert_eq!(out.len(), BLOCK_FRAMES * 2);
    assert!(out.iter().all(|sample| *sample == 0.0));
    assert_eq!(mixer.position(), BLOCK_FRAMES as u64);
}

#[test]
fn clip_before_its_start_stays_silent() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    let mut clip = Clip::new(source, RATE as u64, RATE as u64);
    clip.fade_in = 0;
    project.add_clip(track, clip);

    let mut mixer = Mixer::new(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert!(
        out.iter().all(|sample| *sample == 0.0),
        "片段起点之前不该有声音"
    );
}

#[test]
fn clip_produces_sound_at_its_start() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let mut mixer = Mixer::new(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    let peak = out
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.01, "片段起点处应该有声，实际峰值 {peak}");
}

#[test]
fn seek_into_the_middle_skips_the_clip_head() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let mut mixer = Mixer::new(&project, RATE as u64 / 2);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    let peak = out
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.01, "片段中段应该有声，实际峰值 {peak}");
}

#[test]
fn muted_track_contributes_nothing() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));
    project.track_mut(track).unwrap().mute = true;

    let mut mixer = Mixer::new(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert!(out.iter().all(|sample| *sample == 0.0));
}

#[test]
fn update_from_reuses_streams_when_only_gain_changes() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let mut mixer = Mixer::new(&project, 0);
    let before = mixer.tracks[0].left_gain;

    project.track_mut(track).unwrap().gain_db = -6.0;
    assert!(mixer.update_from(&project), "只改增益不该触发重建");
    assert!(mixer.tracks[0].left_gain < before, "增益应该变小");
}

#[test]
fn update_from_rejects_clip_moves() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new(source, 0, RATE as u64))
        .unwrap();

    let mut mixer = Mixer::new(&project, 0);
    project.move_clip(clip_id, 4_800);
    assert!(
        !mixer.update_from(&project),
        "片段位置变了必须重建，否则解码游标会错位"
    );
}

#[test]
fn update_from_rejects_track_count_changes() {
    let project = Project::new("测试", RATE);
    let mut mixer = Mixer::new(&project, 0);

    let mut bigger = project.clone();
    bigger.add_track("新轨");
    assert!(!mixer.update_from(&bigger));
}

#[test]
fn soft_limit_keeps_loud_signals_in_range() {
    assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
    assert!(soft_limit(4.0) <= 1.0);
    assert!(soft_limit(-4.0) >= -1.0);
    assert!(soft_limit(0.95) > 0.9);
}

#[test]
fn crossfade_in_rises_as_a_quarter_sine() {
    let clip = Clip::new("a.wav".into(), 0, 1000);
    let stream = ClipStream::new(&clip, RATE, 0, 1000, 0);

    assert!(stream.crossfade_gain(0).abs() < 1e-6, "起点应当静音");
    // 中点：sin(45°) ≈ 0.7071，两段功率加起来才恒定。
    assert!((stream.crossfade_gain(500) - 0.707_106_77).abs() < 1e-4);
    assert!(stream.crossfade_gain(999) > 0.999, "快到末端应当接近满音量");
}

#[test]
fn crossfade_out_falls_to_silence_at_the_end() {
    let clip = Clip::new("a.wav".into(), 0, 1000);
    let stream = ClipStream::new(&clip, RATE, 0, 0, 1000);

    assert!(stream.crossfade_gain(0) > 0.999);
    assert!((stream.crossfade_gain(500) - 0.707_106_77).abs() < 1e-4);
    assert!(stream.crossfade_gain(1000).abs() < 1e-6);
}
