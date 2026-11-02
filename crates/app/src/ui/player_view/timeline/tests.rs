//! 时间线的纯函数测试：刻度密度、时间标签、帧换算。

// 只导入被测的纯函数：`use super::*` 会把 `gpui_kit` 的 `test` 宏带进来，
// 遮蔽内置的 `#[test]`，导致宏递归展开。
use super::canvas::{tick_step, time_label};
use super::metrics::MIN_TICK_GAP;
use ngy_daw::time::seconds_to_frames;

#[test]
fn tick_step_is_readable_at_any_zoom() {
    // 4.0 与 400.0 是缩放的两端，见 `timeline_edit` 里的 MIN_ZOOM / MAX_ZOOM。
    for zoom in [4.0, 8.0, 24.0, 100.0, 400.0] {
        let step = tick_step(zoom);
        assert!(
            step as f32 * zoom >= MIN_TICK_GAP || step >= 600.0,
            "zoom {zoom} 时刻度太密：{step}"
        );
    }
}

#[test]
fn time_label_switches_to_minutes() {
    assert_eq!(time_label(0.0), "0s");
    assert_eq!(time_label(59.0), "59s");
    assert_eq!(time_label(60.0), "1:00");
    assert_eq!(time_label(125.0), "2:05");
}

#[test]
fn clip_length_uses_project_frames() {
    // 1.5 秒 @48k 应该是 72000 帧；这和片段放进时间线时的换算一致。
    assert_eq!(seconds_to_frames(1.5, 48_000), 72_000);
}
