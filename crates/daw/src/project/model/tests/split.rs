//! 切分与重叠的模型测试：两半时长、淡化、包络、编辑窗口。

use super::super::project::SPLIT_FADE;
use super::super::*;
use super::project;
use crate::edit::EditOperation;

#[test]
fn split_keeps_both_halves_contiguous() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut original = Clip::new("a.wav".into(), 1000, 4000);
    original.offset = 200;
    original.fade_in = 100;
    original.fade_out = 100;
    let clip_id = project.add_clip(track, original).unwrap();

    let right_id = project.split_clip(clip_id, 2500).unwrap();
    let clips = &project.track(track).unwrap().clips;
    assert_eq!(clips.len(), 2);

    let left = &clips[0];
    let right = &clips[1];
    assert_eq!(left.start, 1000);
    assert_eq!(left.length, 1500);
    assert_eq!(left.end(), right.start);
    // 右半段接着素材的 1200 帧往下读（200 + 1500）。
    assert_eq!(right.offset, 200 + 1500);
    assert_eq!(right.length, 2500);
    assert_eq!(right.start, 2500);
    assert_eq!(right.id, right_id);

    // 切点两侧各留一小段斜坡，避免硬切的咔嗒声。
    assert_eq!(left.fade_out, SPLIT_FADE);
    assert_eq!(right.fade_in, SPLIT_FADE);
    // 外侧的淡化保留。
    assert_eq!(left.fade_in, 100);
    assert_eq!(right.fade_out, 100);
}

#[test]
fn splitting_an_edited_clip_shares_the_edit_list_and_tiles_the_output() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.push_edit(EditOperation::Delete {
        start: 100,
        end: 200,
    });
    clip.push_edit(EditOperation::Normalize { target_db: -1.0 });
    let clip_id = project.add_clip(track, clip).unwrap();

    // 编辑后总长 900，在 300 帧处切：两半窗口首尾相接，拼回整段。
    let right_id = project.split_clip(clip_id, 300).unwrap();
    let left = project.clip(clip_id).unwrap();
    let right = project.clip(right_id).unwrap();
    assert_eq!(left.edit_window, Some((0, 300)));
    assert_eq!(right.edit_window, Some((300, 900)));
    assert_eq!(left.edits, right.edits, "两半共用同一份操作列表");
    assert_eq!(left.offset, right.offset, "有编辑时 offset 不能跟着切点走");
    assert_eq!(left.length, 300);
    assert_eq!(right.length, 600);
    assert_eq!(left.end(), right.start);
    assert!(project.validate().is_ok());

    // 切分件不能再叠加样本级编辑，否则窗口坐标会错位。
    let mut right = right.clone();
    assert!(
        !right.push_edit(EditOperation::Gain { db: -3.0 }),
        "窗口化的片段要拒绝追加操作"
    );
    assert_eq!(right.edits.len(), 2);
}

#[test]
fn splitting_a_windowed_clip_again_stays_inside_the_window() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.push_edit(EditOperation::Delete { start: 0, end: 100 });
    let clip_id = project.add_clip(track, clip).unwrap();
    let right_id = project.split_clip(clip_id, 300).unwrap();

    // 右半的窗口是 [300, 900)，再切一刀只能在这个窗口里继续分。
    let tail_id = project.split_clip(right_id, 500).unwrap();
    assert_eq!(
        project.clip(right_id).unwrap().edit_window,
        Some((300, 500))
    );
    assert_eq!(project.clip(tail_id).unwrap().edit_window, Some((500, 900)));
    assert_eq!(project.clip(right_id).unwrap().length, 200);
    assert_eq!(project.clip(tail_id).unwrap().length, 400);
    assert!(project.validate().is_ok());
}
#[test]
fn split_fade_never_exceeds_the_shorter_half() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 100))
        .unwrap();
    project.split_clip(clip_id, 50).unwrap();

    let clips = &project.track(track).unwrap().clips;
    // 50 帧的一半是 25，比 240 短，淡化必须跟着缩。
    assert_eq!(clips[0].fade_out, 25);
    assert_eq!(clips[1].fade_in, 25);
}

#[test]
fn split_clamps_outer_fades_to_each_half() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut original = Clip::new("a.wav".into(), 0, 1000);
    // 两端的淡化都盖住了整个片段，切完后各自只能落在自己那半段里。
    original.fade_in = 900;
    original.fade_out = 900;
    let clip_id = project.add_clip(track, original).unwrap();

    project.split_clip(clip_id, 300).unwrap();

    let clips = &project.track(track).unwrap().clips;
    assert_eq!(clips[0].fade_in, 300);
    assert_eq!(clips[1].fade_out, 700);
}

#[test]
fn overlapping_clips_report_the_crossfade_span() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let first = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    let second = project
        .add_clip(track, Clip::new("b.wav".into(), 800, 1000))
        .unwrap();

    let overlaps = project.track(track).unwrap().overlaps();
    assert_eq!(overlaps.len(), 1);
    assert_eq!(overlaps[0].before, first);
    assert_eq!(overlaps[0].after, second);
    assert_eq!(overlaps[0].start, 800);
    assert_eq!(overlaps[0].length, 200);
}

#[test]
fn clips_that_only_touch_do_not_crossfade() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    project
        .add_clip(track, Clip::new("b.wav".into(), 1000, 500))
        .unwrap();

    assert!(project.track(track).unwrap().overlaps().is_empty());
}

#[test]
fn a_clip_inside_another_is_clamped_to_its_own_length() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project
        .add_clip(track, Clip::new("a.wav".into(), 0, 4000))
        .unwrap();
    project
        .add_clip(track, Clip::new("b.wav".into(), 500, 1000))
        .unwrap();

    let overlaps = project.track(track).unwrap().overlaps();
    assert_eq!(overlaps.len(), 1);
    // 后段整段都在前段里，重叠长度只能是后段自己的长度。
    assert_eq!(overlaps[0].length, 1000);
}

#[test]
fn split_outside_the_clip_does_nothing() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new("a.wav".into(), 1000, 4000))
        .unwrap();

    assert!(project.split_clip(clip_id, 1000).is_none());
    assert!(project.split_clip(clip_id, 5000).is_none());
    assert!(project.split_clip(clip_id, 0).is_none());
    assert_eq!(project.track(track).unwrap().clips.len(), 1);
}

#[test]
fn split_then_move_keeps_ids_unique() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    let right = project.split_clip(clip_id, 400).unwrap();

    assert!(project.move_clip(right, 800));
    let ids: Vec<u64> = project
        .track(track)
        .unwrap()
        .clips
        .iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn splitting_a_clip_shares_the_envelope_across_the_cut() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    project.clip_mut(clip).unwrap().envelope =
        vec![EnvelopePoint::new(0, 1.0), EnvelopePoint::new(1000, 0.0)];

    let right = project.split_clip(clip, 400).expect("切点落在片段内");

    let left = project.clip(clip).unwrap();
    assert_eq!(left.length, 400);
    assert_eq!(
        left.envelope.last().unwrap().position,
        400,
        "左段末尾要补上切点"
    );

    let right = project.clip(right).unwrap();
    assert_eq!(right.length, 600);
    assert_eq!(
        right.envelope.first().unwrap().position,
        0,
        "右段从切点重新算位置"
    );
    assert_eq!(right.envelope.last().unwrap().position, 600);

    // 切点两侧的值必须相同（0.6），否则切完立刻跳一下。
    let left_edge = left.envelope_factor(400);
    assert!((left_edge - 0.6).abs() < 1e-6, "实际 {left_edge}");
    assert!((right.envelope_factor(0) - left_edge).abs() < 1e-6);
}
