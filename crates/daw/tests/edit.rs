//! 样本级编辑的端到端用例：离线渲染（复用实时混音器）与工程存盘。
//!
//! 实时播放、离线渲染、分轨导出都从 `Mixer::mix` 走同一条取样路；这里用
//! `render_samples` 把离线 PCM 抓出来逐样本比对，混音器单测里另有 `Mixer::mix`
//! 对同一份 `edit::apply` 期望值的逐样本断言，两者合起来就是路径一致性。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ngy_audio_engine::decode;
use ngy_audio_engine::export::{BitDepth, WavSink};

use ngy_daw::edit::{self, EditOperation};
use ngy_daw::engine::render_samples;
use ngy_daw::project::{Clip, Project};
use ngy_daw::time::Frames;

const RATE: u32 = 48_000;

/// 幅度压在 0.25 以下，主输出的软限幅是恒等变换，比对才能是逐样本的。
fn write_ramp(tag: &str, frames: usize) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("ngy-daw-edit-it-{}-{tag}.wav", std::process::id()));
    let mut sink = WavSink::create(&path, RATE, BitDepth::Bits16)
        .unwrap()
        .with_dither(false);
    let mut samples = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let value = ((index % 1000) as f32 + 1.0) / 8192.0;
        samples.push(value);
        samples.push(-value);
    }
    sink.write(&samples).unwrap();
    sink.finish().unwrap();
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

fn project_with(path: &Path, edits: &[EditOperation], source_len: Frames) -> Project {
    let mut project = Project::new("编辑", RATE);
    let track = project.add_track("A");
    let mut clip = Clip::new(path.to_path_buf(), 0, source_len);
    for &operation in edits {
        clip.push_edit(operation);
    }
    project.add_clip(track, clip);
    project
}

fn render(project: &Project) -> Vec<f32> {
    render_samples(project, None, &AtomicBool::new(false)).unwrap()
}

#[test]
fn deleting_a_middle_range_matches_the_expected_pcm() {
    let path = write_ramp("delete", 1_200);
    let source = decode_all(&path);
    let edits = [EditOperation::Delete {
        start: 400,
        end: 800,
    }];
    let project = project_with(&path, &edits, 1_200);

    assert_eq!(project.length(), 800, "片段长度少了 400 帧");
    assert_eq!(render(&project), edit::apply(&edits, &source, 1_200));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn inserted_silence_is_strictly_zero_in_the_render() {
    let path = write_ramp("silence", 1_200);
    let source = decode_all(&path);
    let edits = [EditOperation::InsertSilence {
        at: 500,
        length: 250,
    }];
    let project = project_with(&path, &edits, 1_200);

    let pcm = render(&project);
    assert_eq!(pcm.len(), 1_450 * 2);
    assert!(
        pcm[1_000..1_500].iter().all(|sample| *sample == 0.0),
        "静音段必须逐样本为 0"
    );
    assert_eq!(pcm, edit::apply(&edits, &source, 1_200));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn trim_keeps_only_the_selected_frames() {
    let path = write_ramp("trim", 1_200);
    let source = decode_all(&path);
    let edits = [EditOperation::Trim {
        start: 300,
        end: 1_000,
    }];
    let project = project_with(&path, &edits, 1_200);
    assert_eq!(render(&project), edit::apply(&edits, &source, 1_200));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn seeking_into_an_edited_clip_keeps_the_same_samples() {
    // 从区间中间起渲，相当于实时播放里 seek 之后再听：`ClipStream` 的游标
    // 会跳到对应位置，编辑后的 PCM 必须按游标索引，不能从头重放。
    let path = write_ramp("seek", 1_200);
    let source = decode_all(&path);
    let edits = [EditOperation::InsertSilence {
        at: 300,
        length: 200,
    }];
    let project = project_with(&path, &edits, 1_200);
    let whole = edit::apply(&edits, &source, 1_200);

    let start: Frames = 700;
    let end: Frames = 1_100;
    let part = render_samples(&project, Some((start, end)), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        part,
        whole[(start as usize * 2)..(end as usize * 2)],
        "区间渲染要正好是整段 PCM 的对应切片"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reversed_and_normalized_edits_render_the_expected_pcm() {
    let path = write_ramp("transform", 1_200);
    let source = decode_all(&path);
    let edits = [
        EditOperation::Reverse {
            start: 300,
            end: 700,
        },
        EditOperation::Normalize { target_db: -6.0 },
    ];
    let project = project_with(&path, &edits, 1_200);

    assert_eq!(project.length(), 1_200, "这两个操作不改变时间线长度");
    assert_eq!(render(&project), edit::apply(&edits, &source, 1_200));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_split_edited_clip_renders_the_same_pcm_as_before_the_cut() {
    let path = write_ramp("split", 1_200);
    let source = decode_all(&path);
    let edits = [
        EditOperation::Reverse {
            start: 100,
            end: 500,
        },
        EditOperation::Normalize { target_db: -6.0 },
    ];
    let mut project = project_with(&path, &edits, 1_200);
    let clip_id = project.tracks[0].clips[0].id;
    let total = project.length();

    project.split_clip(clip_id, 500).expect("切点落在片段内");
    assert_eq!(project.length(), total, "两半首尾相接，整条轨不能变长");
    // 切点两侧默认会加一小段斜坡；先关掉，专测「两半的窗口拼回原输出」。
    for clip in &mut project.tracks[0].clips {
        clip.fade_in = 0;
        clip.fade_out = 0;
    }

    assert_eq!(render(&project), edit::apply(&edits, &source, 1_200));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_split_window_survives_a_save_load_round_trip() {
    let path = write_ramp("window", 1_000);
    let project_path = std::env::temp_dir().join(format!(
        "ngy-daw-edit-it-{}-window.ngyproj",
        std::process::id()
    ));
    let edits = [EditOperation::Delete {
        start: 100,
        end: 300,
    }];
    let mut project = project_with(&path, &edits, 1_000);
    let clip_id = project.tracks[0].clips[0].id;
    project.split_clip(clip_id, 300).unwrap();

    ngy_daw::project::save(&project, &project_path).unwrap();
    let loaded = ngy_daw::project::load(&project_path).unwrap();
    let windows: Vec<_> = loaded.tracks[0]
        .clips
        .iter()
        .map(|clip| clip.edit_window)
        .collect();
    assert_eq!(windows, vec![Some((0, 300)), Some((300, 800))]);
    assert_eq!(render(&loaded), render(&project), "存盘前后输出一致");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&project_path);
}

#[test]
fn edits_survive_a_save_load_save_round_trip() {
    let path = write_ramp("persist", 1_000);
    let project_path = std::env::temp_dir().join(format!(
        "ngy-daw-edit-it-{}-persist.ngyproj",
        std::process::id()
    ));
    let edits = [
        EditOperation::Delete {
            start: 200,
            end: 300,
        },
        EditOperation::InsertSilence {
            at: 500,
            length: 50,
        },
    ];
    let project = project_with(&path, &edits, 1_000);

    ngy_daw::project::save(&project, &project_path).unwrap();
    let bytes = std::fs::read(&project_path).unwrap();
    let loaded = ngy_daw::project::load(&project_path).unwrap();
    ngy_daw::project::save(&loaded, &project_path).unwrap();
    assert_eq!(
        std::fs::read(&project_path).unwrap(),
        bytes,
        "存→读→存字节不变"
    );

    let clip = &loaded.tracks[0].clips[0];
    assert_eq!(clip.edits, edits, "操作列表原样回来");
    assert_eq!(clip.source_length, 1_000, "原始素材长度要冻住");
    assert_eq!(clip.length, 950, "编辑后的时间线长度");
    assert_eq!(render(&loaded), render(&project), "存盘前后输出一致");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&project_path);
}

#[test]
fn an_old_project_without_edits_loads_as_before() {
    let path = std::env::temp_dir().join(format!(
        "ngy-daw-edit-it-{}-legacy.ngyproj",
        std::process::id()
    ));
    let json = r#"{
        "version": 1,
        "name": "旧工程",
        "sample_rate": 48000,
        "tracks": [{
            "id": 1, "name": "A", "kind": "Audio", "output": null,
            "clips": [{ "id": 2, "source": "a.wav", "start": 0, "length": 1000 }],
            "effects": [], "sends": [], "gain_db": 0.0, "pan": 0.0,
            "mute": false, "solo": false
        }],
        "buses": [], "master": {"effects": [], "soft_limit": true},
        "automation": [], "markers": []
    }"#;
    std::fs::write(&path, json).unwrap();
    let loaded = ngy_daw::project::load(&path).unwrap();
    let clip = &loaded.tracks[0].clips[0];
    assert!(clip.edits.is_empty());
    assert_eq!(clip.source_frames(), 1_000);
    assert_eq!(clip.length, 1_000);
    assert_eq!(clip.rate, 1.0, "旧工程默认一倍速");
    assert_eq!(clip.pitch_semitones, 0.0, "旧工程默认不变调");
    assert!(!clip.is_time_fitted());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn rate_and_pitch_survive_a_save_load_round_trip() {
    let path = write_ramp("rate", 600);
    let project_path = std::env::temp_dir().join(format!(
        "ngy-daw-edit-it-{}-rate.ngyproj",
        std::process::id()
    ));
    let mut project = project_with(&path, &[], 600);
    let clip_id = project.tracks[0].clips[0].id;
    {
        let clip = project.clip_mut(clip_id).unwrap();
        clip.set_rate(0.5);
        clip.set_pitch(3.0);
    }
    assert_eq!(project.length(), 1_200, "半速后时间线长度翻倍");

    ngy_daw::project::save(&project, &project_path).unwrap();
    let loaded = ngy_daw::project::load(&project_path).unwrap();
    let clip = &loaded.tracks[0].clips[0];
    assert_eq!(clip.rate, 0.5);
    assert_eq!(clip.pitch_semitones, 3.0);
    assert_eq!(clip.length, 1_200);
    assert_eq!(render(&loaded), render(&project));

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&project_path);
}
