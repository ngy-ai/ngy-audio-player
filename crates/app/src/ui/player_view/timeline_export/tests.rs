//! 导出区间的像素 / 秒 ↔ 工程帧换算，以及目标格式的推断。
//!
//! 这些函数不碰界面状态，输入什么就输出什么，适合做成纯函数单测。

use std::path::PathBuf;

use ngy_audio_engine::export::{BITRATES, DEFAULT_BITRATE, ExportFormat};
use ngy_daw::engine::{CustomPreset, Dither, RenderPreset};

use super::paths::normalize_target;
use super::range::{range_from_pixels, range_from_seconds};
use super::settings::{
    bitrate_setting, dither_setting, next_bitrate, next_dither, next_preset, preset_setting,
    segment_head_setting,
};

// `gpui_kit` 也有一个 `test` 属性，glob 导入后会盖掉 std 的 `#[test]`。
use core::prelude::v1::test;

#[test]
fn target_format_follows_the_extension() {
    for format in ExportFormat::ALL {
        let path = PathBuf::from("mix").with_extension(format.extension());
        assert_eq!(normalize_target(path).1, format);
    }
}

#[test]
fn unknown_extension_falls_back_to_wav() {
    let (path, format) = normalize_target(PathBuf::from("mix.xyz"));
    assert_eq!(format, ExportFormat::Wav);
    assert_eq!(path, PathBuf::from("mix.wav"), "认不出的扩展名要换成 .wav");
}

#[test]
fn missing_extension_gets_one() {
    let (path, format) = normalize_target(PathBuf::from("mix"));
    assert_eq!(format, ExportFormat::Wav);
    assert_eq!(path, PathBuf::from("mix.wav"));
}

#[test]
fn dragged_pixels_become_a_frame_range() {
    // 24 px/秒、48 kHz：240 像素 = 10 秒，480 像素 = 20 秒。
    assert_eq!(
        range_from_pixels(240.0, 480.0, 24.0, 48_000, 48_000 * 30, &[], false),
        Some((480_000, 960_000))
    );
}

#[test]
fn backwards_drag_is_normalized() {
    assert_eq!(
        range_from_pixels(480.0, 240.0, 24.0, 48_000, 48_000 * 30, &[], false),
        Some((480_000, 960_000))
    );
}

#[test]
fn tiny_drags_select_nothing() {
    assert_eq!(
        range_from_pixels(10.0, 10.5, 24.0, 48_000, 48_000, &[], false),
        None
    );
    assert_eq!(
        range_from_pixels(240.0, 480.0, 24.0, 48_000, 0, &[], false),
        None
    );
}

#[test]
fn range_is_clamped_to_the_project() {
    let length = 48_000;
    assert_eq!(
        range_from_pixels(0.0, 2400.0, 24.0, 48_000, length, &[], false),
        Some((0, length)),
        "拖到工程末尾之外要截住"
    );
}

#[test]
fn drag_endpoints_snap_to_whole_seconds() {
    assert_eq!(
        range_from_pixels(50.0, 242.0, 24.0, 48_000, 48_000 * 30, &[], true),
        Some((96_000, 480_000)),
        "两个落点距整秒都只有 2 像素"
    );
}

#[test]
fn drag_endpoints_snap_to_clip_boundaries() {
    let boundaries = [60_000, 504_000]; // 1.25 秒与 10.5 秒。
    assert_eq!(
        range_from_pixels(33.0, 249.0, 24.0, 48_000, 48_000 * 30, &boundaries, true,),
        Some((60_000, 504_000)),
        "片段边界比整秒更近时应当吸附到片段"
    );
}

#[test]
fn drag_endpoints_snap_to_marker_positions() {
    // 标记 62_000 帧（≈1.2917s），落点在 1.25s：标记在阈值内且比整秒近。
    // `set_export_range` 会把工程里的 marker 位置放进这组候选。
    let boundaries = [62_000, 504_000];
    assert_eq!(
        range_from_pixels(30.0, 249.0, 24.0, 48_000, 48_000 * 30, &boundaries, true),
        Some((62_000, 504_000)),
        "标记应当参与选区端点的吸附"
    );
}

#[test]
fn fine_drag_keeps_subsecond_positions() {
    let boundaries = [60_000, 504_000];
    assert_eq!(
        range_from_pixels(33.0, 249.0, 24.0, 48_000, 48_000 * 30, &boundaries, false,),
        Some((66_000, 498_000))
    );
}

#[test]
fn exact_seconds_become_a_frame_range() {
    assert_eq!(
        range_from_seconds(" 1.25 ", "12.5", 48_000, 48_000 * 30),
        Some((60_000, 600_000))
    );
}

#[test]
fn invalid_exact_ranges_are_rejected() {
    let length = 48_000 * 30;
    for (start, end) in [
        ("", "1"),
        ("nope", "1"),
        ("NaN", "1"),
        ("-1", "1"),
        ("2", "2"),
        ("3", "2"),
        ("0", "31"),
        ("0", "0.000001"),
    ] {
        assert_eq!(
            range_from_seconds(start, end, 48_000, length),
            None,
            "不该接受区间 {start} – {end}"
        );
    }
}

#[test]
fn bitrate_cycle_walks_all_steps() {
    // 轮换起点不影响顺序：128 → 192 → 256 → 128。
    let mut bitrate = BITRATES[0];
    let mut seen = vec![bitrate];
    for _ in 1..BITRATES.len() {
        bitrate = next_bitrate(bitrate);
        seen.push(bitrate);
    }
    assert_eq!(seen, BITRATES.to_vec());
    assert_eq!(next_bitrate(bitrate), BITRATES[0], "转一圈回到起点");
    assert!(
        BITRATES.contains(&DEFAULT_BITRATE),
        "默认码率应当是可选档位之一"
    );
    // 设置文件里的未知值不该让轮换卡死。
    assert_eq!(next_bitrate(100), *BITRATES.last().unwrap());
}

#[test]
fn bitrate_settings_are_stable_strings() {
    assert_eq!(BITRATES.map(bitrate_setting), ["128", "192", "256"]);
}

#[test]
fn preset_cycle_walks_all_modes() {
    let mut preset = RenderPreset::Manual;
    let mut seen = vec![preset_setting(preset)];
    for _ in 0..4 {
        preset = next_preset(preset);
        seen.push(preset_setting(preset));
    }
    assert_eq!(seen, ["manual", "streaming", "podcast", "cd", "manual"]);
}

#[test]
fn custom_preset_survives_a_settings_round_trip() {
    let custom = CustomPreset {
        bitrate_kbps: 128,
        ..Default::default()
    };
    let text = preset_setting(RenderPreset::Custom(custom));
    let restored = text.strip_prefix("custom:").and_then(CustomPreset::decode);
    assert_eq!(restored, Some(custom), "重启后读回的自定义预设应当一致");
}

#[test]
fn segment_head_setting_is_a_flag() {
    assert_eq!(segment_head_setting(false), "0");
    assert_eq!(segment_head_setting(true), "1");
}

#[test]
fn dither_cycle_maps_to_settings_values() {
    let mut dither = Dither::Auto;
    let mut values = Vec::new();
    for _ in 0..3 {
        values.push(dither_setting(dither));
        dither = next_dither(dither);
    }
    assert_eq!(values, ["auto", "always", "off"]);
    assert_eq!(dither, Dither::Auto, "转三档后回到起点");
}
