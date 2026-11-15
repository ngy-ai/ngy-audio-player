//! 按圈折叠的纯计算：不碰设备、不碰文件。

use super::*;

const RATE: Frames = 48_000;

/// 按块喂进去，返回每次要写的下标区间，并把留下的帧数记账。
fn feed(fold: &mut LapFold, blocks: &[usize]) -> Vec<Range<usize>> {
    blocks
        .iter()
        .map(|&frames| {
            let window = fold.window(frames);
            fold.advance(window.len());
            window
        })
        .collect()
}

#[test]
fn a_full_lap_is_followed_by_a_partial_one_when_the_user_stops() {
    let mut fold = LapFold::new(0, 1_000, 0).expect("区间合法");
    // 两块凑满一圈，第三块只录到一半就停手。
    feed(&mut fold, &[600, 600]);

    let laps = fold.laps();
    assert_eq!(laps.len(), 2);
    assert_eq!(
        laps[0],
        Lap {
            offset: 0,
            start: 0,
            frames: 1_000
        },
        "第一圈整圈，从文件头开始"
    );
    assert_eq!(
        laps[1],
        Lap {
            offset: 1_000,
            start: 0,
            frames: 200
        },
        "第二圈紧接在第一圈后面，还没录满"
    );
}

#[test]
fn pre_roll_before_the_range_is_skipped_then_the_range_starts_exactly() {
    // 从区间前 700 帧的地方按下录音：前一块整块在区间外，后一块只有尾巴进区间。
    let mut fold = LapFold::new(1_000, 2_000, 300).expect("区间合法");
    let windows = feed(&mut fold, &[512, 512]);

    assert_eq!(windows[0], 512..512, "整块都在区间前，一帧都不写");
    assert_eq!(windows[1], 188..512, "区间开头落在这一块的第 188 帧");
    let laps = fold.laps();
    assert_eq!(laps.len(), 1);
    assert_eq!(
        laps[0],
        Lap {
            offset: 0,
            start: 1_000,
            frames: 324
        },
        "预卷不算进第一圈，第一圈从区间开头起"
    );
}

#[test]
fn a_block_that_straddles_a_lap_boundary_is_split_between_two_laps() {
    // 一圈只有 100 帧，一块 250 帧一口气跨过两个圈边界。
    let mut fold = LapFold::new(0, 100, 0).expect("区间合法");
    feed(&mut fold, &[250]);

    let laps = fold.laps();
    assert_eq!(laps.len(), 3);
    assert_eq!(
        laps.iter()
            .map(|lap| (lap.offset, lap.frames))
            .collect::<Vec<_>>(),
        vec![(0, 100), (100, 100), (200, 50)],
        "圈与圈首尾相接，边界落在块中间也不丢样本"
    );
}

#[test]
fn recording_from_the_middle_of_the_range_starts_with_a_short_lap() {
    // 从区间中间按下：第一圈只有剩下的那截，第二圈才是整圈。
    let mut fold = LapFold::new(0, 1_000, 400).expect("区间合法");
    feed(&mut fold, &[700]);

    let laps = fold.laps();
    assert_eq!(
        laps[0],
        Lap {
            offset: 0,
            start: 400,
            frames: 600
        },
        "第一圈起点是按下录音的位置"
    );
    assert_eq!(
        laps[1],
        Lap {
            offset: 600,
            start: 0,
            frames: 100
        },
        "绕回之后从区间开头重新开始，所以能和后面的几遍归成一组"
    );
}

#[test]
fn keeping_six_status_quo_laps_does_not_skip_anything() {
    // 六圈多一点：每圈长度一致、offset 连续，总帧数等于实际留下的样本数。
    let span = RATE;
    let mut fold = LapFold::new(2 * span, 3 * span, 2 * span).expect("区间合法");
    let blocks = vec![512usize; 600];
    feed(&mut fold, &blocks);

    let laps = fold.laps();
    assert_eq!(laps.len(), 7, "六整圈加一条没录满的");
    let mut expected_offset = 0;
    for lap in &laps {
        assert_eq!(lap.offset, expected_offset, "offset 必须首尾相接");
        assert_eq!(lap.start, 2 * span, "每圈都落在区间开头");
        expected_offset += lap.frames;
    }
    assert_eq!(
        expected_offset,
        600 * 512,
        "留下的样本一帧不少地进了文件（预卷为零）"
    );
}

#[test]
fn an_empty_or_reversed_range_is_not_a_loop() {
    assert!(LapFold::new(1_000, 1_000, 0).is_none());
    assert!(LapFold::new(2_000, 1_000, 0).is_none());
}
