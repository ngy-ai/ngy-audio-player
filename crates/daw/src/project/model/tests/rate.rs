//! 变速 / 变调在工程模型里的测试：切分坐标与范围校验。

use super::super::*;
use super::project;
use crate::edit::EditOperation;

#[test]
fn splitting_a_rate_clip_scales_the_source_offset() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.set_rate(2.0);
    let clip_id = project.add_clip(track, clip).unwrap();

    let right_id = project.split_clip(clip_id, 200).unwrap();
    let left = project.clip(clip_id).unwrap();
    let right = project.clip(right_id).unwrap();
    assert_eq!(left.length, 200);
    assert_eq!(right.length, 300, "时间线长度按切点分，不是按素材");
    assert_eq!(right.offset, 400, "切点 200 帧 × 2 倍速 = 素材 400 帧");
    assert_eq!(right.rate, 2.0);
    assert!(project.validate().is_ok());
}

#[test]
fn splitting_a_rate_clip_with_edits_scales_the_window() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.push_edit(EditOperation::Delete {
        start: 100,
        end: 200,
    });
    clip.set_rate(2.0);
    let clip_id = project.add_clip(track, clip).unwrap();
    assert_eq!(project.clip(clip_id).unwrap().length, 450);

    let right_id = project.split_clip(clip_id, 200).unwrap();
    let left = project.clip(clip_id).unwrap();
    let right = project.clip(right_id).unwrap();
    assert_eq!(left.edit_window, Some((0, 400)), "切点 200 帧 × 2 倍速");
    assert_eq!(right.edit_window, Some((400, 900)));
    assert_eq!(left.length, 200);
    assert_eq!(right.length, 250);
    assert!(project.validate().is_ok());
}

#[test]
fn validate_rejects_rate_and_pitch_out_of_range() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.rate = 0.0;
    project.add_clip(track, clip).unwrap();
    assert!(project.validate().is_err(), "0 倍速必须拒绝");

    let mut project = Project::new("测试工程", 48_000);
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.pitch_semitones = 24.0;
    project.add_clip(track, clip).unwrap();
    assert!(project.validate().is_err(), "超过一个八度必须拒绝");
}
