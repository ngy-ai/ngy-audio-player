//! 录音延迟校准：校准值怎么换算成帧、怎么挪片段起点。
//!
//! 真机测偏移要一根「输出接回输入」的线，这里只验换算与边界：宿主测不出设备的
//! 采集缓冲，所以用户填多少就补多少，补错方向比不补更糟，边界必须钉死。

use super::project;

#[test]
fn a_hundred_ms_shifts_the_take_start_back_by_4800_frames() {
    let mut project = project();
    project.record_latency_ms = 100.0;
    assert_eq!(project.record_offset_frames(), 4_800);
    assert_eq!(project.record_start(10_000), 5_200);
}

#[test]
fn the_start_never_goes_before_the_project_origin() {
    let mut project = project();
    project.record_latency_ms = 500.0;
    assert_eq!(project.record_start(1_000), 0, "前移不该越过工程开头");
    assert_eq!(project.record_start(0), 0);
}

#[test]
fn without_calibration_the_start_stays_where_the_playhead_was() {
    let project = project();
    assert_eq!(project.record_offset_frames(), 0);
    assert_eq!(project.record_start(48_000), 48_000);
}

#[test]
fn nonsensical_calibration_is_rejected_when_the_project_loads() {
    let mut project = project();
    assert!(project.validate().is_ok(), "默认值必须合法");

    project.record_latency_ms = 5_000.0;
    assert!(project.validate().is_err(), "半秒以上说明填错了");
    project.record_latency_ms = f32::NAN;
    assert!(project.validate().is_err());
    project.record_latency_ms = -1.0;
    assert!(project.validate().is_err(), "素材不会比播放头还早到");
}
