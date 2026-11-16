//! 共享面的单元测试：装载 / 探测不丢、寻址精度、错误只取一次、循环与短淡入淡出。

use std::sync::atomic::Ordering;

use crate::meta::TrackMeta;

use super::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn track(path: &str, duration: Option<Duration>) -> std::sync::Arc<TrackMeta> {
    let mut meta = TrackMeta::placeholder(Path::new(path));
    meta.duration = duration;
    std::sync::Arc::new(meta)
}

#[test]
fn metadata_probed_before_load_is_not_lost() {
    let shared = Shared::new("测试设备".into());
    let path = "C:/music/sample.wav";

    // 后台探测先回来：此时引擎里还没有「当前曲目」，旧逻辑会直接丢掉。
    shared.refresh_track(track(path, Some(Duration::from_secs(41))));
    assert_eq!(shared.snapshot().duration, 0.0);

    // Load 命令随后才到，拿的还是占位曲目；应该把探测结果补回来。
    shared.begin_load(track(path, None));
    assert_eq!(shared.snapshot().duration, 41.0);
    assert_eq!(
        shared.snapshot().track.and_then(|track| track.duration),
        Some(Duration::from_secs(41))
    );
}

#[test]
fn seeking_keeps_sub_millisecond_precision() {
    // DAW 按帧定位：48 kHz 下 1 毫秒是 48 帧，丢掉余数就不是「误差 0」了。
    let shared = Shared::new("测试设备".into());
    let rate = 48_000u32;
    for frames in [0u64, 1, 47, 48, 12_345, 123_456_789] {
        shared.seek_to(frames as f64 / rate as f64);
        let back = (shared.position_seconds() * rate as f64).round() as u64;
        assert_eq!(back, frames, "定位到 {frames} 帧应当零误差");
    }
    shared.seek_to(2.5);
    assert_eq!(shared.position_seconds(), 2.5);
}

#[test]
fn probe_result_for_another_track_is_not_applied() {
    let shared = Shared::new("测试设备".into());
    let path = PathBuf::from("C:/music/a.wav");
    shared.begin_load(track(path.to_str().unwrap(), None));

    shared.refresh_track(track("C:/music/b.wav", Some(Duration::from_secs(3))));
    assert_eq!(shared.snapshot().duration, 0.0);

    shared.refresh_track(track(path.to_str().unwrap(), Some(Duration::from_secs(7))));
    assert_eq!(shared.snapshot().duration, 7.0);
}

#[test]
fn output_error_is_consumed_once() {
    let shared = Shared::new("test".into());
    shared.report_output_error("设备断开".into());
    assert_eq!(shared.take_output_error().as_deref(), Some("设备断开"));
    assert_eq!(shared.take_output_error(), None);
}

#[test]
fn loop_clock_wraps_at_the_end_for_every_lap() {
    let shared = Shared::new("test".into());
    shared.set_loop_range(Some((2_000, 5_000)));
    assert_eq!(shared.loop_position_ms(1_999), 1_999);
    assert_eq!(shared.loop_position_ms(4_999), 4_999);
    assert_eq!(shared.loop_position_ms(5_000), 2_000);
    assert_eq!(shared.loop_position_ms(5_500), 2_500);
    assert_eq!(shared.loop_position_ms(11_000), 2_000);

    shared.set_loop_range(None);
    assert_eq!(shared.loop_position_ms(11_000), 11_000);
}

#[test]
fn ab_loop_round_trips_and_rejects_degenerate_ranges() {
    let shared = Shared::new("test".into());
    assert_eq!(shared.ab_loop(), None);

    shared.set_ab_loop(Some((2.5, 9.0)));
    assert_eq!(shared.ab_loop(), Some((2.5, 9.0)));

    // B 不在 A 后面（或区间太短）时按「没开」处理，免得解码线程反复 seek。
    shared.set_ab_loop(Some((9.0, 2.5)));
    assert_eq!(shared.ab_loop(), None);
    shared.set_ab_loop(Some((3.0, 3.02)));
    assert_eq!(shared.ab_loop(), None);

    shared.set_ab_loop(Some((1.0, 4.0)));
    shared.set_ab_loop(None);
    assert_eq!(shared.ab_loop(), None);
}

#[test]
fn short_fade_handshake_reports_the_requested_epoch_and_boundary() {
    let shared = Shared::new("测试设备".into());
    assert_eq!(shared.short_fade_done(), 0);
    let epoch = shared.request_short_fade();
    assert_eq!(shared.short_fade_epoch(), epoch);
    shared.set_short_fade_boundary_ms(1_234);
    shared.finish_short_fade(epoch);
    assert_eq!(shared.short_fade_done(), epoch);
    assert_eq!(shared.short_fade_boundary_seconds(), 1.234);
}

#[test]
fn rebasing_the_clock_does_not_reset_the_seek_epoch() {
    let shared = Shared::new("测试设备".into());
    let before = shared.seek_epoch.load(Ordering::Relaxed);
    shared.rebase_clock(1.25);
    assert_eq!(shared.seek_epoch.load(Ordering::Relaxed), before);
    assert_eq!(shared.position_seconds(), 1.25);
    shared.seek_to(2.5);
    assert_eq!(shared.seek_epoch.load(Ordering::Relaxed), before + 1);
}
