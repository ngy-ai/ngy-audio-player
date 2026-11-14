//! take 组的分段选遍：区间覆盖、展开成普通片段、失效与校验。

use std::path::PathBuf;

use serde_json::json;

use super::project;
use crate::project::Clip;
use crate::project::Track;
use crate::project::model::project::COMP_FADE;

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

    // 接缝处后一段往前拉 COMP_FADE 帧，前一段不缩短：它照旧播到原终点，
    // 尾巴上按交叉淡化淡出。组首、组尾都不往外拉。
    assert_eq!(clips[0].source, PathBuf::from("b.wav"));
    assert_eq!(
        (clips[0].start, clips[0].length, clips[0].offset),
        (0, 12_000, 0),
        "组首段不该往前拉"
    );
    assert_eq!(clips[1].source, PathBuf::from("a.wav"));
    assert_eq!(
        (clips[1].start, clips[1].length, clips[1].offset),
        (12_000 - COMP_FADE, 12_000 + COMP_FADE, 12_000 - COMP_FADE)
    );
    assert_eq!(clips[2].source, PathBuf::from("b.wav"));
    assert_eq!(
        (clips[2].start, clips[2].length, clips[2].offset),
        (24_000 - COMP_FADE, 24_000 + COMP_FADE, 24_000 - COMP_FADE)
    );
    assert_eq!(clips[2].end(), RATE, "组尾不该被拉长");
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
fn the_mixer_side_sees_a_crossfade_at_each_comp_seam() {
    // 展开段之间真的重叠了：混音器拿同一份片段去算 `overlaps_of` 就能查到，
    // 交叉淡化不用在混音器里另写一份。
    let (mut project, track, first, second, group) = two_takes();
    project
        .set_comp_segment(group, 12_000, 24_000, first)
        .unwrap();

    let clips = project.audible_clips(project.track(track).unwrap());
    let overlaps = Track::overlaps_of(&clips);
    assert_eq!(overlaps.len(), 2, "三段之间两条接缝");
    assert_eq!(overlaps[0].before, clips[0].id);
    assert_eq!(overlaps[0].after, clips[1].id);
    assert_eq!(overlaps[0].length, COMP_FADE);
    assert_eq!(overlaps[1].length, COMP_FADE);
    assert_eq!(overlaps[1].after, clips[2].id);
    assert_eq!(overlaps[1].start, 24_000 - COMP_FADE);

    // 界面画的是未展开的整段：那边不该冒出交叉淡化。
    assert!(
        project.track(track).unwrap().overlaps().is_empty(),
        "未展开的 take 组之间没有重叠"
    );
    let _ = second;
}

#[test]
fn a_short_piece_keeps_room_for_both_of_its_fades() {
    // 10 ms 的交叉淡化套在 100 帧的小段上：两侧各让一半，中间还能留出平坦段，
    // 否则这一小截从头到尾都在斜坡上，等于把它淡没了。
    let (mut project, track, first, second, group) = two_takes();
    project
        .set_comp_segment(group, 12_000, 12_100, first)
        .unwrap();

    let clips = project.audible_clips(project.track(track).unwrap());
    assert_eq!(clips.len(), 3, "中间那一小截来自另一遍");
    // 进这一小段时，后段（100 帧）只能让出 50 帧。
    assert_eq!(clips[1].start, 12_000 - 50);
    assert_eq!(clips[1].length, 150);

    let overlaps = Track::overlaps_of(&clips);
    assert_eq!(overlaps[0].length, 50, "短段的前一次淡化被长度夹住");
    assert!(
        overlaps[1].length <= clips[1].length / 2,
        "后一次淡化不该超过这一小段的一半：{}",
        overlaps[1].length
    );
    assert!(
        overlaps[0].length + overlaps[1].length < clips[1].length,
        "两次淡化加起来要留在段内，不能被吃光"
    );
    let _ = second;
}

#[test]
fn a_comp_that_covers_the_whole_group_needs_no_crossfade() {
    let (mut project, track, first, _second, group) = two_takes();
    project.set_comp_segment(group, 0, RATE, first).unwrap();

    let clips = project.audible_clips(project.track(track).unwrap());
    assert_eq!(clips.len(), 1, "整段只用一遍时不该展开成好几段");
    assert_eq!((clips[0].start, clips[0].length), (0, RATE));
    assert!(Track::overlaps_of(&clips).is_empty());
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
