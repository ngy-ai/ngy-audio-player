//! 编辑映射表的纯函数单测：不碰文件、不碰解码器。

use super::apply::{Piece, pieces};
use super::*;
use crate::time::Frames;

/// 左右声道都放帧号，一眼能看出取的是哪一段源头帧。
fn signal(frames: Frames) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames as usize * 2);
    for index in 0..frames {
        out.push(index as f32);
        out.push(-(index as f32));
    }
    out
}

fn left(pcm: &[f32]) -> Vec<f32> {
    pcm.chunks_exact(2).map(|frame| frame[0]).collect()
}

#[test]
fn no_edits_pass_the_source_through_unchanged() {
    let source = signal(8);
    assert_eq!(apply(&[], &source, 8), source);
    assert_eq!(logical_length(&[], 8), 8);
}

#[test]
fn trim_keeps_only_the_requested_source_range() {
    let edits = [EditOperation::Trim { start: 3, end: 6 }];
    assert_eq!(logical_length(&edits, 10), 3);
    assert_eq!(left(&apply(&edits, &signal(10), 10)), vec![3.0, 4.0, 5.0]);
}

#[test]
fn delete_splices_the_two_sides_together() {
    let edits = [EditOperation::Delete { start: 3, end: 6 }];
    assert_eq!(logical_length(&edits, 8), 5);
    assert_eq!(
        left(&apply(&edits, &signal(8), 8)),
        vec![0.0, 1.0, 2.0, 6.0, 7.0]
    );
    assert_eq!(
        left(&apply(&edits, &signal(8), 8))[3],
        6.0,
        "后续内容要接上"
    );
}

#[test]
fn inserted_silence_is_exactly_zero() {
    let edits = [EditOperation::InsertSilence { at: 3, length: 4 }];
    assert_eq!(logical_length(&edits, 6), 10);
    let pcm = apply(&edits, &signal(6), 6);
    assert_eq!(pcm.len(), 20);
    assert!(
        pcm[6..14].iter().all(|sample| *sample == 0.0),
        "静音段严格为 0"
    );
    assert_eq!(
        left(&pcm),
        vec![0.0, 1.0, 2.0, 0.0, 0.0, 0.0, 0.0, 3.0, 4.0, 5.0]
    );
}

#[test]
fn coordinates_always_refer_to_the_original_material() {
    // 两次删除都按原始素材坐标：先删 2..4，再删 6..8，结果应保留 0,1,4,5,8,9。
    // 若第二次按「上一步之后的坐标」解释，删掉的会是 8,9。
    let edits = [
        EditOperation::Delete { start: 2, end: 4 },
        EditOperation::Delete { start: 6, end: 8 },
    ];
    assert_eq!(
        left(&apply(&edits, &signal(10), 10)),
        vec![0.0, 1.0, 4.0, 5.0, 8.0, 9.0]
    );
}

#[test]
fn an_insert_and_a_delete_compose_without_drifting() {
    let edits = [
        EditOperation::InsertSilence { at: 2, length: 3 },
        // 删的是原始素材 4..6，不是插入静音之后的 4..6。
        EditOperation::Delete { start: 4, end: 6 },
    ];
    assert_eq!(logical_length(&edits, 8), 9);
    assert_eq!(
        left(&apply(&edits, &signal(8), 8)),
        vec![0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 3.0, 6.0, 7.0]
    );
}

#[test]
fn trimming_then_inserting_places_silence_relative_to_the_source() {
    let edits = [
        EditOperation::Trim { start: 2, end: 6 },
        EditOperation::InsertSilence { at: 4, length: 2 },
    ];
    assert_eq!(
        left(&apply(&edits, &signal(10), 10)),
        vec![2.0, 3.0, 0.0, 0.0, 4.0, 5.0]
    );
}

#[test]
fn adjacent_source_pieces_are_coalesced() {
    let edits = [EditOperation::Delete { start: 3, end: 3 }];
    let list = pieces(&edits, 10);
    assert_eq!(
        list,
        vec![Piece::Source {
            from: 0,
            length: 10
        }],
        "空删除不该把一段拆成两段"
    );
}

#[test]
fn a_short_source_is_zero_padded_not_panicked() {
    let edits = [EditOperation::Trim { start: 0, end: 6 }];
    let pcm = apply(&edits, &signal(3), 6);
    assert_eq!(pcm.len(), 12);
    assert_eq!(left(&pcm), vec![0.0, 1.0, 2.0, 0.0, 0.0, 0.0]);
}

#[test]
fn the_cache_cap_follows_the_project_rate() {
    assert_eq!(max_source_frames(48_000), 48_000 * 60);
    assert_eq!(max_source_frames(44_100), 44_100 * 60);
    assert_eq!(MAX_EDIT_SECONDS, 60);
}

#[test]
fn validate_rejects_nonsense_ranges() {
    let source_len = 100;
    assert!(validate(&[EditOperation::Delete { start: 5, end: 5 }], source_len).is_err());
    assert!(validate(&[EditOperation::Delete { start: 8, end: 3 }], source_len).is_err());
    assert!(validate(&[EditOperation::Trim { start: 0, end: 101 }], source_len).is_err());
    assert!(
        validate(
            &[EditOperation::InsertSilence { at: 101, length: 2 }],
            source_len
        )
        .is_err()
    );
    assert!(validate(&[EditOperation::Trim { start: 0, end: 0 }], source_len).is_err());
    assert!(validate(&[EditOperation::Delete { start: 0, end: 100 }], source_len).is_err());
    assert!(validate(&[EditOperation::Delete { start: 10, end: 20 }], source_len).is_ok());
}

#[test]
fn insertion_point_follows_the_original_material() {
    let edits = [EditOperation::InsertSilence { at: 3, length: 4 }];
    assert_eq!(insertion_point(&[], 10, 5), 5);
    assert_eq!(insertion_point(&edits, 10, 2), 2, "静音之前");
    assert_eq!(
        insertion_point(&edits, 10, 4),
        3,
        "静音里取插入时的素材坐标"
    );
    assert_eq!(insertion_point(&edits, 10, 8), 4, "静音之后要减掉 4 帧");
    assert_eq!(insertion_point(&edits, 10, 99), 10, "超出末尾夹到末尾");
}

#[test]
fn selection_maps_back_to_the_original_material() {
    let source_len = 10;
    assert_eq!(selection_to_source(&[], source_len, 2, 5), Some((2, 5)));

    let edits = [EditOperation::InsertSilence { at: 3, length: 4 }];
    // 插入点之前的选区不受影响。
    assert_eq!(selection_to_source(&edits, source_len, 1, 3), Some((1, 3)));
    // 插入点之后的选区要减掉 4 帧静音。
    assert_eq!(selection_to_source(&edits, source_len, 7, 9), Some((3, 5)));
    // 选区跨过静音，映射不唯一。
    assert_eq!(selection_to_source(&edits, source_len, 2, 8), None);

    let deleted = [EditOperation::Delete { start: 4, end: 6 }];
    assert_eq!(
        selection_to_source(&deleted, source_len, 6, 8),
        Some((8, 10))
    );
    // 跨过删除点的选区在素材上不连续，拒绝而不是多删。
    assert_eq!(selection_to_source(&deleted, source_len, 3, 6), None);
    assert_eq!(selection_to_source(&[], source_len, 5, 5), None);
}
