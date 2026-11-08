//! 区间裁剪：块落在区间前、压边界、跨过整段、落在区间后四种情形。
//!
//! 这些用例只算下标，不碰音频设备：裁剪算错等于录音整体错位或短一截，
//! 值得单独立一个文件守着。

use super::*;

fn trim(punch: Option<(Frames, Frames)>, origin: Frames) -> PunchTrim {
    PunchTrim::new(
        punch.and_then(|(start, end)| Punch::new(start, end)),
        origin,
    )
}

#[test]
fn an_empty_or_reversed_span_is_not_a_range() {
    assert!(Punch::new(10, 10).is_none(), "空区间什么都不该录");
    assert!(Punch::new(20, 10).is_none(), "反向区间按没开处理");
    assert_eq!(Punch::new(10, 20).map(|punch| punch.frames()), Some(10));
}

#[test]
fn without_a_range_every_frame_is_kept() {
    let mut trim = trim(None, 48_000);
    assert_eq!(trim.window(512), 0..512);
    assert_eq!(trim.window(512), 0..512);
    assert_eq!(trim.first_frame(), Some(48_000), "起点就是原样报的位置");
    assert_eq!(trim.punch_frames(), None, "没区间就别按区间算长度");
}

#[test]
fn blocks_before_the_range_keep_nothing() {
    // 预卷：已经读到第 0..1024 帧，区间从 2000 起。
    let mut trim = trim(Some((2_000, 3_000)), 0);
    assert_eq!(trim.window(512), 512..512);
    assert_eq!(trim.window(512), 512..512);
    assert!(trim.first_frame().is_none(), "还没进区间，不该有起点");
}

#[test]
fn a_block_straddling_the_start_keeps_only_its_tail() {
    // 第一块 0..1024，区间是 200..1000：只写区间那一段。
    let mut trim = trim(Some((200, 1_000)), 0);
    assert_eq!(trim.window(1024), 200..1_000);
    assert_eq!(trim.first_frame(), Some(200), "文件第一帧就是区间开头");
}

#[test]
fn the_end_cuts_the_block_and_everything_after() {
    let mut trim = trim(Some((0, 700)), 0);
    assert_eq!(trim.window(512), 0..512);
    assert_eq!(trim.window(512), 0..188, "过了终点的部分不要");
    assert!(trim.window(512).is_empty(), "再往后一块都不留");
    assert_eq!(trim.punch_frames(), Some(700));
}

#[test]
fn a_range_that_starts_mid_stream_uses_the_origin_offset() {
    // 从第 5000 帧起录，区间是 5000..6000：正好整块都在区间里。
    let mut trim = trim(Some((5_000, 6_000)), 5_000);
    assert_eq!(trim.window(512), 0..512);
    assert_eq!(trim.window(512), 0..488);
    assert_eq!(trim.first_frame(), Some(5_000));
}

#[test]
fn kept_frames_add_up_to_the_range_whatever_the_block_size() {
    // 块大小故意不整除区间长度：拼起来必须正好是区间那一截，不多不少。
    let (start, end) = (1_234, 9_876);
    let (origin, block) = (1_000, 377);
    let mut trim = trim(Some((start, end)), origin);
    let mut kept = 0;
    let mut rounds = 0;
    // 区间读完后再多推两块：多出来的样本不能进文件。
    let enough = (end - origin) as usize + 2 * block;
    loop {
        kept += trim.window(block).len();
        rounds += 1;
        if rounds * block >= enough {
            break;
        }
    }
    assert_eq!(trim.first_frame(), Some(start), "起点应当正好落在区间开头");
    assert_eq!(kept as Frames, end - start, "多留或少留都是错位");
}
