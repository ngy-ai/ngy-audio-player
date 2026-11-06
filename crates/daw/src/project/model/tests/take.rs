//! take 组：同段录音怎么归组、怎么切、删了之后谁顶上。
//!
//! 「同一段内容的多遍录音」在时间线上完全重合，所以只有一条能出声；
//! 这里的每条断言都在守住这一点。

use std::path::PathBuf;

use super::project;
use crate::project::Clip;

/// 一条录音片段。`name` 用来在断言里分清是哪一遍录的。
fn take_clip(start: u64, length: u64, name: &str) -> Clip {
    let mut clip = Clip::new(PathBuf::from(name), start, length);
    clip.take = true;
    clip
}

#[test]
fn the_first_take_stands_alone_and_later_ones_form_a_group() {
    let mut project = project();
    let track = project.add_track("人声");

    let first = project
        .add_take(track, take_clip(48_000, 96_000, "a"))
        .unwrap();
    assert_eq!(
        project.clip(first).unwrap().take_group,
        None,
        "只有一条时没有「挑哪遍」的问题，不进组"
    );

    let second = project
        .add_take(track, take_clip(48_000, 96_000, "b"))
        .unwrap();
    let third = project
        .add_take(track, take_clip(48_000, 96_000, "c"))
        .unwrap();

    let group = project.clip(first).unwrap().take_group.expect("归组了");
    assert_eq!(project.clip(second).unwrap().take_group, Some(group));
    assert_eq!(project.clip(third).unwrap().take_group, Some(group));
    assert_eq!(project.takes_of(first).len(), 3);

    // 后录的盖住先录的：只有最后一遍在播。
    assert!(!project.clip(first).unwrap().take_active);
    assert!(!project.clip(second).unwrap().take_active);
    assert!(project.clip(third).unwrap().take_active);
}

#[test]
fn switching_takes_leaves_exactly_one_playing() {
    let mut project = project();
    let track = project.add_track("人声");
    let first = project
        .add_take(track, take_clip(48_000, 96_000, "a"))
        .unwrap();
    let second = project
        .add_take(track, take_clip(48_000, 96_000, "b"))
        .unwrap();

    assert!(project.set_active_take(first));
    assert!(project.clip(first).unwrap().take_active);
    assert!(!project.clip(second).unwrap().take_active);

    assert!(project.set_active_take(second));
    assert!(!project.clip(first).unwrap().take_active);
    assert!(project.clip(second).unwrap().take_active);

    // 不在组里的片段没得切。
    let import = project
        .add_clip(track, Clip::new(PathBuf::from("x.wav"), 0, 48_000))
        .unwrap();
    assert!(!project.set_active_take(import));
}

#[test]
fn deleting_the_playing_take_promotes_another_one() {
    let mut project = project();
    let track = project.add_track("人声");
    let first = project
        .add_take(track, take_clip(48_000, 96_000, "a"))
        .unwrap();
    let second = project
        .add_take(track, take_clip(48_000, 96_000, "b"))
        .unwrap();

    // 删的是当前 take（第二遍），同组只剩第一遍，它必须顶上，否则这段就哑了。
    project.remove_clip(second).unwrap();
    assert_eq!(project.takes_of(first).len(), 1);
    assert!(project.clip(first).unwrap().take_active);

    // 删掉唯一的一条也让「同组其它 take」原封不动。
    let third = project
        .add_take(track, take_clip(48_000, 96_000, "c"))
        .unwrap();
    project.remove_clip(third).unwrap();
    assert_eq!(
        project.track(track).unwrap().clips.len(),
        1,
        "删除 take 不该连带删掉同组别的片段"
    );
}

#[test]
fn a_different_start_point_is_a_different_performance() {
    let mut project = project();
    let track = project.add_track("人声");
    let first = project
        .add_take(track, take_clip(48_000, 96_000, "a"))
        .unwrap();
    let later = project
        .add_take(track, take_clip(96_000, 96_000, "b"))
        .unwrap();

    assert_eq!(project.clip(first).unwrap().take_group, None);
    assert_eq!(
        project.clip(later).unwrap().take_group,
        None,
        "起点不同就是另一段内容，不该归组"
    );
}

#[test]
fn imported_material_never_joins_a_take_group() {
    let mut project = project();
    let track = project.add_track("人声");
    project
        .add_clip(track, Clip::new(PathBuf::from("import.wav"), 0, 48_000))
        .unwrap();
    let take = project.add_take(track, take_clip(0, 48_000, "a")).unwrap();

    assert_eq!(
        project.clip(take).unwrap().take_group,
        None,
        "同起点的导入素材不参与归组"
    );
}

#[test]
fn only_the_playing_take_decides_how_long_the_project_is() {
    let mut project = project();
    let track = project.add_track("人声");
    let first = project.add_take(track, take_clip(0, 48_000, "a")).unwrap();
    // 第二遍录得长得多，并且成为当前 take。
    let second = project.add_take(track, take_clip(0, 480_000, "b")).unwrap();

    assert_eq!(project.length(), 480_000, "按当前 take 算长度");
    project.set_active_take(first);
    assert_eq!(
        project.length(),
        48_000,
        "被搁下的 take 再长也不该把工程和导出范围撑长"
    );
    assert!(project.track(track).unwrap().end() == 48_000);
    assert!(project.clip(second).is_some());
}

#[test]
fn two_playing_takes_in_one_group_are_rejected_on_load() {
    let mut project = project();
    let track = project.add_track("人声");
    project.add_take(track, take_clip(0, 48_000, "a")).unwrap();
    project.add_take(track, take_clip(0, 48_000, "b")).unwrap();
    assert!(project.validate().is_ok(), "正常归组要能通过校验");

    // 手改 JSON 让两条都出声：直接双份，加载时就拦下。
    for clip in &mut project.tracks[0].clips {
        clip.take_active = true;
    }
    assert!(project.validate().is_err());
}
