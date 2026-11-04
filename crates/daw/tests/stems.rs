//! 分轨导出的端到端用例：真实解码、混音、写多个 WAV 全跑一遍。
//!
//! 盯的是几件容易做歪的事：文件数对不对、每条分轨是不是只到它自己最后一个
//! 片段、默认口径不掺总线、勾选「包含总线」时分轨相加能不能还原整条混音。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ngy_audio_engine::decode;
use ngy_daw::engine::{RenderOptions, StemOptions, render_stems, render_wav};
use ngy_daw::project::{Clip, EffectKind, Project};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("ngy-daw-stems-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn decode_all(path: &Path) -> Vec<f32> {
    let mut decoder = decode::open(path, RATE).unwrap();
    let mut out = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        out.extend_from_slice(&chunk);
    }
    out
}

fn peak_of(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()))
}

fn stem_options(include_bus: bool) -> RenderOptions {
    RenderOptions {
        stems: Some(StemOptions { include_bus }),
        ..Default::default()
    }
}

/// 每一轨都比前一轨长，用来验证分轨各自截到自己最后一个片段。
fn three_tracks() -> Option<Project> {
    let tone = sample("tone.wav")?;
    let mut project = Project::new("分轨", RATE);
    for (name, length) in [
        ("短", RATE as u64 / 4),
        ("中", RATE as u64 / 2),
        ("长", RATE as u64),
    ] {
        let track = project.add_track(name);
        project.add_clip(track, Clip::new(tone.clone(), 0, length));
        // 压低电平：三条叠起来也别碰到主总线的软限幅。
        project.track_mut(track).unwrap().gain_db = -20.0;
    }
    Some(project)
}

#[test]
fn each_track_gets_one_file_ending_at_its_last_clip() {
    let Some(project) = three_tracks() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let dir = temp_dir("lengths");
    let target = dir.join("分轨.wav");

    let files = render_stems(
        &project,
        None,
        &target,
        stem_options(false),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert_eq!(files.len(), 3, "三条音频轨应当出三个文件");
    for (index, file) in files.iter().enumerate() {
        assert!(file.is_file(), "{} 没有写出来", file.display());
        let expected = project.tracks[index].end();
        assert_eq!(
            std::fs::metadata(file).unwrap().len(),
            44 + expected * 4,
            "{} 的长度应当等于该轨最后一个片段的结尾",
            file.display()
        );
        assert!(
            peak_of(&decode_all(file)) > 0.001,
            "{} 是静音的",
            file.display()
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn names_follow_project_ordinal_and_track() {
    let Some(project) = three_tracks() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let dir = temp_dir("names");
    let files = render_stems(
        &project,
        None,
        dir.join("随便起的名字.wav"),
        stem_options(false),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let names: Vec<String> = files
        .iter()
        .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["分轨_01_短.wav", "分轨_02_中.wav", "分轨_03_长.wav"]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bus_tracks_do_not_get_a_file_of_their_own() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("总线", RATE);
    let audio = project.add_track("人声");
    project.add_clip(audio, Clip::new(tone, 0, RATE as u64));
    let bus = project.add_bus("鼓组总线");
    project.set_track_output(audio, Some(bus)).unwrap();

    let dir = temp_dir("bus");
    let files = render_stems(
        &project,
        None,
        dir.join("总线.wav"),
        stem_options(false),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert_eq!(files.len(), 1, "总线不该单独出文件");
    assert!(files[0].ends_with("总线_01_人声.wav"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_stems_skip_the_bus_and_the_master() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("口径", RATE);
    let audio = project.add_track("轨");
    project.add_clip(audio, Clip::new(tone, 0, RATE as u64));
    // 总线推到底、主推子也推到底：默认口径下分轨都不该受它们影响。
    let bus = project.add_bus("静音总线");
    project.track_mut(bus).unwrap().gain_db = -60.0;
    project.set_track_output(audio, Some(bus)).unwrap();
    project.master_mut().gain_db = -60.0;

    let dir = temp_dir("dry");
    let files = render_stems(
        &project,
        None,
        dir.join("口径.wav"),
        stem_options(false),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    // 先读出来：后面两次渲染会写同名文件，把它覆盖掉。
    let dry = decode_all(&files[0]);
    assert!(peak_of(&dry) > 0.01, "默认口径不该被下游总线与主推子掐掉");

    // 主链挂个 EQ 再来一遍：分轨是「不含总线」的，主链处理不该混进去。
    project.add_master_effect(EffectKind::Eq);
    let files = render_stems(
        &project,
        None,
        dir.join("口径.wav"),
        stem_options(false),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert_eq!(
        decode_all(&files[0]),
        dry,
        "主链 EQ 不应当进分轨，否则每条分轨会被处理两遍"
    );

    // 勾了「包含总线」，同一份工程就该被这两级推子压成静音。
    let files = render_stems(
        &project,
        None,
        dir.join("口径.wav"),
        stem_options(true),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert!(
        peak_of(&decode_all(&files[0])) < 0.001,
        "含总线的口径要如实反映总线与主推子"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stems_add_up_to_the_mix_when_buses_are_included() {
    let (Some(tone), Some(other)) = (sample("tone.wav"), sample("tone.flac")) else {
        eprintln!("跳过：缺少 testdata/tone.wav 或 tone.flac");
        return;
    };
    let mut project = Project::new("还原", RATE);
    let first = project.add_track("A");
    project.add_clip(first, Clip::new(tone, 0, RATE as u64));
    let second = project.add_track("B");
    project.add_clip(second, Clip::new(other, 0, RATE as u64));
    // 两条都压低 20 dB：既避开软限幅，也能测出相对音量没被拉平。
    project.track_mut(first).unwrap().gain_db = -20.0;
    project.track_mut(second).unwrap().gain_db = -20.0;
    // 声像一个偏左、一个偏右：求和时不能只对单声道。
    project.track_mut(first).unwrap().pan = -0.5;
    project.track_mut(second).unwrap().pan = 0.5;

    let dir = temp_dir("sum");
    let mix_path = dir.join("mix.wav");
    render_wav(&project, None, &mix_path, &AtomicBool::new(false), |_| {}).unwrap();
    let mix = decode_all(&mix_path);

    let files = render_stems(
        &project,
        None,
        dir.join("还原.wav"),
        stem_options(true),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert_eq!(files.len(), 2);

    let mut sum = vec![0.0f32; mix.len()];
    for file in &files {
        let samples = decode_all(file);
        assert_eq!(samples.len(), mix.len(), "两条分轨都该和混音一样长");
        for (target, value) in sum.iter_mut().zip(samples) {
            *target += value;
        }
    }

    let peak = peak_of(&mix);
    assert!(peak > 0.001, "整条混音是静音的，测不出东西");
    let diff = mix
        .iter()
        .zip(&sum)
        .fold(0.0f32, |worst, (a, b)| worst.max((a - b).abs()));
    // 16 bit 量化误差本身就在 1e-4 量级，留一点余量。
    assert!(
        diff < 1e-3,
        "分轨相加应当还原整条混音：最大偏差 {diff}（峰值 {peak}）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_muted_track_exports_silence() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("静音", RATE);
    let audible = project.add_track("有声");
    project.add_clip(audible, Clip::new(tone.clone(), 0, RATE as u64));
    let muted = project.add_track("静音");
    project.add_clip(muted, Clip::new(tone, 0, RATE as u64));
    project.track_mut(muted).unwrap().mute = true;

    let dir = temp_dir("mute");
    let files = render_stems(
        &project,
        None,
        dir.join("静音.wav"),
        stem_options(false),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert_eq!(files.len(), 2, "静音轨也要出文件，只是内容全零");
    assert!(peak_of(&decode_all(&files[0])) > 0.001);
    assert_eq!(
        peak_of(&decode_all(&files[1])),
        0.0,
        "静音轨的分轨应当全是 0"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancelling_leaves_no_files_behind() {
    let Some(project) = three_tracks() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let dir = temp_dir("cancel");
    let result = render_stems(
        &project,
        None,
        dir.join("取消.wav"),
        stem_options(false),
        &AtomicBool::new(true),
        |_| {},
    );

    assert!(result.is_err(), "取消应当报错");
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    assert!(left.is_empty(), "取消后不该留下半截文件");

    let _ = std::fs::remove_dir_all(&dir);
}
