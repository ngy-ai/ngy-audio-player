//! 带样本级编辑的片段在混音器里逐样本对不对。
//!
//! 实时播放、离线渲染、分轨导出都从 `Mixer::mix` 进到这里，所以这一份断言
//! 同时是三条路径的「听到的是不是同一份」保证。参考信号由 `edit::apply`
//! 直接从解码结果算出来，不另写一套插值。

use std::path::{Path, PathBuf};

use ngy_audio_engine::decode;
use ngy_audio_engine::export::{BitDepth, WavSink};

use crate::edit::{self, EditOperation};
use crate::project::{Clip, Project};

use super::*;

/// 生成一段渐变的立体声 WAV。幅度压在 0.25 以下，主输出的软限幅就是恒等变换。
fn write_ramp(tag: &str, frames: usize) -> PathBuf {
    let path = std::env::temp_dir().join(format!("ngy-daw-{}-edit-{tag}.wav", std::process::id()));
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

/// 工程里只放一个片段，按操作列表编辑，返回路径、素材 PCM 与工程。
fn project_with(
    tag: &str,
    edits: &[EditOperation],
    source_frames: usize,
) -> (PathBuf, Vec<f32>, Project) {
    let path = write_ramp(tag, source_frames);
    let source = decode_all(&path);
    let mut project = Project::new("编辑", RATE);
    let track = project.add_track("A");
    let mut clip = Clip::new(path.clone(), 0, source_frames as Frames);
    for &operation in edits {
        clip.push_edit(operation);
    }
    project.add_clip(track, clip);
    (path, source, project)
}

/// 把 `edit::apply` 的结果套上主输出软限幅，作为混音器的期望值。
fn expected(edits: &[EditOperation], source: &[f32], source_len: Frames) -> Vec<f32> {
    edit::apply(edits, source, source_len)
        .iter()
        .map(|sample| soft_limit(*sample))
        .collect()
}

fn assert_samples(actual: &[f32], want: &[f32]) {
    assert_eq!(actual.len(), want.len(), "长度要一致");
    for (index, (actual, want)) in actual.iter().zip(want).enumerate() {
        assert_eq!(actual, want, "第 {index} 个样本不一致");
    }
}

#[test]
fn a_clip_without_edits_is_still_sample_exact() {
    let (path, source, project) = project_with("plain", &[], 1_000);
    let mixed = mix_all(&project);
    let want: Vec<f32> = source.iter().map(|sample| soft_limit(*sample)).collect();
    assert_samples(&mixed[..want.len()], &want);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn deleting_the_middle_splices_the_samples_exactly() {
    let edits = [EditOperation::Delete {
        start: 300,
        end: 700,
    }];
    let (path, source, project) = project_with("delete", &edits, 1_000);
    assert_eq!(project.length(), 600, "片段在时间线上短了 400 帧");

    let mixed = mix_all(&project);
    let want = expected(&edits, &source, 1_000);
    assert_eq!(want.len(), 1_200);
    assert_samples(&mixed[..want.len()], &want);
    // 后半段确实接上了第 700 帧，而不是重播开头。
    assert_ne!(want[600], want[0]);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn inserted_silence_is_exactly_zero_in_the_mix() {
    let edits = [EditOperation::InsertSilence {
        at: 300,
        length: 200,
    }];
    let (path, source, project) = project_with("silence", &edits, 1_000);
    assert_eq!(project.length(), 1_200);

    let mixed = mix_all(&project);
    assert!(
        mixed[600..1_000].iter().all(|sample| *sample == 0.0),
        "插入的 200 帧应当严格为 0"
    );
    let want = expected(&edits, &source, 1_000);
    assert_samples(&mixed[..want.len()], &want);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn trim_keeps_only_the_selected_source_frames() {
    let edits = [EditOperation::Trim {
        start: 200,
        end: 900,
    }];
    let (path, source, project) = project_with("trim", &edits, 1_000);
    assert_eq!(project.length(), 700);

    let mixed = mix_all(&project);
    let want = expected(&edits, &source, 1_000);
    assert_samples(&mixed[..want.len()], &want);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn several_edits_compose_in_the_mix() {
    let edits = [
        EditOperation::InsertSilence {
            at: 200,
            length: 100,
        },
        EditOperation::Delete {
            start: 400,
            end: 600,
        },
    ];
    let (path, source, project) = project_with("compose", &edits, 1_000);
    assert_eq!(project.length(), 900);

    let mixed = mix_all(&project);
    let want = expected(&edits, &source, 1_000);
    assert_samples(&mixed[..want.len()], &want);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reversed_and_normalized_edits_match_the_reference() {
    let edits = [
        EditOperation::Reverse {
            start: 100,
            end: 400,
        },
        EditOperation::Normalize { target_db: -6.0 },
    ];
    let (path, source, project) = project_with("transform", &edits, 1_000);
    assert_eq!(project.length(), 1_000, "反转与规范化都不改变长度");

    let mixed = mix_all(&project);
    let want = expected(&edits, &source, 1_000);
    assert_samples(&mixed[..want.len()], &want);
    let peak = want
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(
        (peak - 10f32.powf(-6.0 / 20.0)).abs() < 1e-3,
        "规范化后峰值应落在目标附近：{peak}"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn splitting_an_edited_clip_keeps_the_mix_sample_exact() {
    let edits = [
        EditOperation::Delete {
            start: 200,
            end: 400,
        },
        EditOperation::Normalize { target_db: -6.0 },
    ];
    let (path, source, mut project) = project_with("split", &edits, 1_000);
    let clip_id = project.tracks[0].clips[0].id;
    let total = project.length();
    project.split_clip(clip_id, 300).expect("切点落在片段内");
    assert_eq!(project.length(), total, "两半首尾相接，整条轨不能变长");
    // 切点两侧默认会加一小段斜坡；先关掉，专测「两半的窗口拼回原输出」。
    for clip in &mut project.tracks[0].clips {
        clip.fade_in = 0;
        clip.fade_out = 0;
    }

    let mixed = mix_all(&project);
    let want = expected(&edits, &source, 1_000);
    assert_eq!(want.len(), total as usize * 2);
    assert_samples(&mixed[..want.len()], &want);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn changing_the_edit_list_forces_a_mixer_rebuild() {
    let (path, _, project) = project_with("rebuild", &[], 1_000);
    let mut mixer = mixer(&project, 0);
    let mut changed = project.clone();
    changed.tracks[0].clips[0].push_edit(EditOperation::Delete {
        start: 100,
        end: 200,
    });
    assert!(
        !mixer.update_from(&changed),
        "编辑列表换了采样映射，不能就地改系数"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn over_the_cache_cap_fails_with_a_chinese_hint() {
    let mut project = Project::new("超长", RATE);
    let track = project.add_track("A");
    let cap = edit::max_source_frames(RATE);
    let mut clip = Clip::new(PathBuf::from("missing.wav"), 0, cap + 1);
    clip.push_edit(EditOperation::Delete { start: 0, end: 1 });
    project.add_clip(track, clip);

    let error = project.validate().unwrap_err();
    assert!(error.contains("秒"), "错误信息要点明上限：{error}");
    assert!(error.contains("切分"), "错误信息要给可操作的建议：{error}");
}
