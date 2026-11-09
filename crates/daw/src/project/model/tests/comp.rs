//! take 组的分段选遍：区间覆盖、展开成普通片段、失效与校验。

use std::path::PathBuf;

use serde_json::json;

use super::project;
use crate::project::Clip;

const RATE: u64 = 48_000;

fn take_clip(name: &str) -> Clip {
    let mut clip = Clip::new(PathBuf::from(name), 0, RATE);
    clip.take = true;
    clip
}

/// 两遍同起点的录音，返回 `(工程, 轨, 第一遍, 第二遍, 组号)`。
fn two_takes() -> (crate::project::Project, u64, u64, u64, u64) {
    let mut project = project();
    let track = project.add_track("人声");
    let first = project.add_take(track, take_clip("a.wav")).unwrap();
    let second = project.add_take(track, take_clip("b.wav")).unwrap();
    let group = project.clip(first).unwrap().take_group.unwrap();
    (project, track, first, second, group)
}

#[test]
fn overlapping_assignments_replace_each_other_and_gaps_fall_back_to_the_active_take() {
    let (mut project, _track, first, second, group) = two_takes();

    project
        .set_comp_segment(group, 12_000, 24_000, first)
        .unwrap();
    assert_eq!(project.comp_take_at(group, 18_000), Some(first));
    assert_eq!(
        project.comp_take_at(group, 6_000),
        None,
        "空档退回当前 take"
    );

    // 后一段盖掉前半、并把第二遍推到更后面。
    project
        .set_comp_segment(group, 18_000, 36_000, second)
        .unwrap();
    assert_eq!(project.comp_take_at(group, 15_000), Some(first));
    assert_eq!(project.comp_take_at(group, 24_000), Some(second));
    assert_eq!(project.comp_take_at(group, 40_000), None);
    assert!(project.has_comp(group));
}

#[test]
fn audible_clips_expand_into_plain_pieces_with_matching_source_offsets() {
    let (mut project, track, first, _second, group) = two_takes();
    project
        .set_comp_segment(group, 12_000, 24_000, first)
        .unwrap();

    let track = project.track(track).unwrap();
    let clips = project.audible_clips(track);
    assert_eq!(clips.len(), 3, "空档 + 覆盖段 + 空档应当展开成三段");

    assert_eq!(clips[0].source, PathBuf::from("b.wav"));
    assert_eq!(
        (clips[0].start, clips[0].length, clips[0].offset),
        (0, 12_000, 0)
    );
    assert_eq!(clips[1].source, PathBuf::from("a.wav"));
    assert_eq!(
        (clips[1].start, clips[1].length, clips[1].offset),
        (12_000, 12_000, 12_000)
    );
    assert_eq!(clips[2].source, PathBuf::from("b.wav"));
    assert_eq!(
        (clips[2].start, clips[2].length, clips[2].offset),
        (24_000, 24_000, 24_000)
    );
    for clip in &clips {
        assert!(clip.take_group.is_none(), "展开段不该再被 take 过滤挡掉");
        assert!(clip.plays());
        assert_eq!(clip.fade_in, 0);
        assert_eq!(clip.fade_out, 0);
        assert!(clip.envelope.is_empty());
    }
    let mut ids: Vec<u64> = clips.iter().map(|clip| clip.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 3, "展开段的 id 不能互相撞");
    assert!(ids.iter().all(|id| id & (1 << 63) != 0), "展开段用高位 id");
    assert_eq!(project.length(), RATE, "拼版不该把工程撑长");
}

#[test]
fn clearing_comp_returns_to_one_whole_take() {
    let (mut project, track, first, second, group) = two_takes();
    project.set_comp_segment(group, 0, RATE / 2, first).unwrap();
    assert!(project.clear_comp(group));
    assert!(!project.has_comp(group));

    let track = project.track(track).unwrap();
    let clips = project.audible_clips(track);
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].id, second, "清掉拼版后仍播当前 take");
    assert_eq!(clips[0].take_group, Some(group));
}

#[test]
fn removing_or_moving_a_take_drops_its_comp() {
    let (mut project, _track, first, _second, group) = two_takes();
    project.set_comp_segment(group, 0, RATE / 2, first).unwrap();
    project.remove_clip(first);
    assert!(!project.has_comp(group), "删掉被引用的 take 后拼版要作废");

    let (mut project, _track, first, _second, group) = two_takes();
    project.set_comp_segment(group, 0, RATE / 2, first).unwrap();
    assert!(project.move_clip(first, 4_800));
    assert!(!project.has_comp(group), "挪动 take 后绝对帧区间要作废");
}

#[test]
fn edited_or_sped_up_takes_cannot_be_comped() {
    let (mut project, track, first, _second, group) = two_takes();
    project.track_mut(track).unwrap().clips[0].rate = 1.5;
    assert!(!project.can_comp(group));
    assert!(project.set_comp_segment(group, 0, RATE / 2, first).is_err());
}

#[test]
fn a_selection_outside_the_group_is_rejected() {
    let (mut project, _track, first, _second, group) = two_takes();
    let result = project.set_comp_segment(group, RATE * 2, RATE * 3, first);
    assert!(result.is_err());
    assert!(!project.has_comp(group), "失败的指定不该留下半份拼版");
}

#[test]
fn validate_rejects_a_comp_pointing_at_an_unknown_take() {
    let (mut project, _track, first, _second, group) = two_takes();
    project.set_comp_segment(group, 0, RATE / 2, first).unwrap();

    let mut value = serde_json::to_value(&project).unwrap();
    value["comps"][group.to_string()][0]["take_id"] = json!(999_999);
    let restored: crate::project::Project = serde_json::from_value(value).unwrap();
    let reason = restored.validate().unwrap_err();
    assert!(reason.contains("不存在的片段"), "报错要说清原因：{reason}");
}
