//! 素材丢失后的重新定位：按文件名找回，同名一律交给用户。
//!
//! 这些都是真实文件系统上的场景，靠临时目录跑，不依赖 `testdata/`。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ngy_audio_engine::decode;
use ngy_audio_engine::export::{BitDepth, WavSink};
use ngy_daw::engine::render_wav;
use ngy_daw::project::{
    Clip, Project, ambiguous_candidates, apply_relink_choices, missing_sources, relink,
};

const RATE: u32 = 48_000;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-daw-relink-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 造一个引用 `sources` 的工程；素材本身不必存在（多数用例就是要它缺失）。
fn project_with(sources: &[&Path]) -> Project {
    let mut project = Project::new("重定位", RATE);
    let track = project.add_track("人声");
    for (index, source) in sources.iter().enumerate() {
        project
            .add_clip(
                track,
                Clip::new((*source).to_path_buf(), index as u64 * 100, RATE as u64),
            )
            .expect("轨还在");
    }
    project
}

fn touch(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("建父目录");
    }
    std::fs::write(path, b"fake").expect("写占位文件");
}

fn clip_sources(project: &Project) -> Vec<PathBuf> {
    project
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .map(|clip| clip.source.clone())
        .collect()
}

#[test]
fn a_missing_source_is_found_by_file_name() {
    let root = temp_dir("unique");
    let moved = root.join("素材/kick.wav");
    touch(&moved);

    let missing = root.join("搬家前/kick.wav");
    let mut project = project_with(&[&missing]);
    assert_eq!(
        missing_sources(&project),
        vec![missing.clone()],
        "先要能统计出缺失"
    );

    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 1);
    assert!(report.is_complete(), "唯一候选应当直接找回：{report:?}");
    assert_eq!(
        clip_sources(&project),
        vec![moved],
        "路径要改写到磁盘上的真路径"
    );
}

#[test]
fn two_files_with_the_same_name_are_left_for_the_user_to_pick() {
    let root = temp_dir("ambiguous");
    touch(&root.join("take-a/kick.wav"));
    touch(&root.join("take-b/kick.wav"));

    let missing = root.join("老位置/kick.wav");
    let mut project = project_with(&[&missing]);

    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 0, "不该自作主张挑一个");
    assert_eq!(report.ambiguous, vec!["kick.wav".to_string()]);
    assert_eq!(clip_sources(&project), vec![missing], "没确定就不动工程");
}

#[test]
fn a_source_that_is_not_under_the_root_stays_missing() {
    let root = temp_dir("unresolved");
    touch(&root.join("别的文件.wav"));

    let missing = root.join("丢了/snare.wav");
    let mut project = project_with(&[&missing]);

    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 0);
    assert_eq!(report.unresolved, vec![missing.clone()]);
    assert!(!report.is_complete());
    assert_eq!(clip_sources(&project), vec![missing]);
}

#[test]
fn existing_sources_are_never_rewritten() {
    let root = temp_dir("keep");
    let kept = root.join("keep.wav");
    touch(&kept);
    // 同名文件在别处也有，但工程里这条本来就是好的，不该被换成另一份。
    touch(&root.join("backup/keep.wav"));

    let mut project = project_with(&[&kept]);
    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 0);
    assert_eq!(clip_sources(&project), vec![kept]);
}

#[test]
fn one_file_used_by_several_clips_only_needs_to_be_found_once() {
    let root = temp_dir("shared");
    let moved = root.join("assets/loop.wav");
    touch(&moved);

    let missing = root.join("old/loop.wav");
    let mut project = project_with(&[&missing, &missing]);
    assert_eq!(missing_sources(&project).len(), 1, "同一个路径只报一次");

    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 2, "两个片段都指着它，两个都要改");
    assert_eq!(clip_sources(&project), vec![moved.clone(), moved]);
}

#[test]
fn matching_ignores_case_so_windows_and_mac_projects_both_work() {
    let root = temp_dir("case");
    // 工程里写的是 `Kick.WAV`，磁盘上是 `kick.wav`。
    let on_disk = root.join("sub/kick.wav");
    touch(&on_disk);

    let missing = root.join("old/Kick.WAV");
    let mut project = project_with(&[&missing]);

    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 1, "大小写不同也要能找到：{report:?}");
    assert_eq!(clip_sources(&project), vec![on_disk]);
}

#[test]
fn a_project_with_nothing_missing_reports_nothing() {
    let root = temp_dir("nothing");
    let present = root.join("a.wav");
    touch(&present);

    let mut project = project_with(&[&present]);
    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 0);
    assert!(report.is_complete());
}

#[test]
fn a_relinked_source_plays_and_exports_again() {
    // 素材只在「新位置」，工程里还指着「旧位置」：重定位之后要能真的出声，
    // 不只是路径字符串对得上。导出走的就是播放那条离线渲染。
    let root = temp_dir("render");
    let moved = root.join("assets/tone.wav");
    std::fs::create_dir_all(moved.parent().unwrap()).expect("建素材目录");
    let frames = RATE as usize;
    let mut sink = WavSink::create(&moved, RATE, BitDepth::Bits24).expect("建素材文件");
    let mut samples = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let phase = index as f64 / RATE as f64 * 440.0 * std::f64::consts::TAU;
        let value = (phase.sin() * 0.5) as f32;
        samples.push(value);
        samples.push(value);
    }
    sink.write(&samples).unwrap();
    sink.finish().unwrap();

    let missing = root.join("old/tone.wav");
    let mut project = project_with(&[&missing]);
    assert_eq!(missing_sources(&project).len(), 1, "先确认素材确实是缺的");

    let report = relink(&mut project, &root);
    assert_eq!(report.relinked, 1, "{report:?}");
    assert!(missing_sources(&project).is_empty(), "重定位后不该再有缺失");

    let out = root.join("mix.wav");
    render_wav(&project, None, &out, &AtomicBool::new(false), |_| {})
        .expect("重定位后导出应当成功");

    let mut decoder = decode::open(&out, RATE).expect("打开导出的文件");
    let mut peak = 0.0f32;
    while let Some(chunk) = decoder.next_chunk().expect("解码导出的文件") {
        peak = chunk
            .iter()
            .fold(peak, |peak, sample| peak.max(sample.abs()));
    }
    assert!(
        (peak - 0.5).abs() < 0.05,
        "导出应当还原 0.5 的 440 Hz 正弦，实际峰值 {peak}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ambiguous_candidates_lists_every_real_path_without_touching_the_project() {
    let root = temp_dir("choices");
    let first = root.join("take-a/kick.wav");
    let second = root.join("take-b/kick.wav");
    touch(&first);
    touch(&second);
    // 大小写不同也算同名候选：展示用工程里的原始写法。
    let missing = root.join("old/Kick.WAV");
    let project = project_with(&[&missing]);

    let choices = ambiguous_candidates(&project, &root);
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].file_name, "Kick.WAV");
    assert_eq!(choices[0].candidates, vec![first.clone(), second.clone()]);
    assert_eq!(clip_sources(&project), vec![missing], "查询不该改工程");
}

#[test]
fn applying_a_choice_rewrites_every_clip_with_that_name_and_keeps_existing_ones() {
    let root = temp_dir("apply-choice");
    let picked = root.join("take-b/kick.wav");
    touch(&picked);
    touch(&root.join("take-a/kick.wav"));
    let kept = root.join("already-here.wav");
    touch(&kept);
    let missing = root.join("old/kick.wav");

    let mut project = project_with(&[&missing, &missing, &kept]);
    let mut choices = BTreeMap::new();
    choices.insert("kick.wav".to_string(), picked.clone());

    assert_eq!(apply_relink_choices(&mut project, &choices), 2);
    assert_eq!(
        clip_sources(&project),
        vec![picked.clone(), picked, kept],
        "同名缺失片段全改，已经能打开的素材不动"
    );
    assert!(
        missing_sources(&project).is_empty(),
        "逐项指定之后不该还有找不到的素材"
    );

    // 选了一个不存在的文件时宁可不改，也别把工程指向另一份空气。
    let mut bad = BTreeMap::new();
    bad.insert("kick.wav".to_string(), root.join(" nowhere /kick.wav"));
    let before = clip_sources(&project);
    assert_eq!(apply_relink_choices(&mut project, &bad), 0);
    assert_eq!(clip_sources(&project), before);
}
