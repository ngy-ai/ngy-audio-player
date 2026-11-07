//! 素材丢失后的重新定位：按文件名找回，同名一律交给用户。
//!
//! 这些都是真实文件系统上的场景，靠临时目录跑，不依赖 `testdata/`。

use std::path::{Path, PathBuf};

use ngy_daw::project::{Clip, Project, missing_sources, relink};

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
