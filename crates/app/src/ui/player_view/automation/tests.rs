//! 子轨道的几何单测：界面折线必须和求值函数逐点一致。

use ngy_audio_engine::dsp::EQ_RANGE_DB;
use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN, value_at};
use ngy_daw::project::{AutomationLane, AutomationPoint, Curve, EffectParams, ParamTarget};
use ngy_daw::time::seconds_to_frames;

use super::geometry::*;

const RATE: u32 = 48_000;
const WIDTH: f32 = 960.0;
const ZOOM: f32 = 960.0;

fn lane(param: &str, points: &[(u64, f32, Curve)]) -> AutomationLane {
    let mut lane = AutomationLane::new(1, ParamTarget::track_param(7, param));
    lane.points = points
        .iter()
        .map(|(position, value, curve)| {
            let mut point = AutomationPoint::new(*position, *value);
            point.curve = *curve;
            point
        })
        .collect();
    lane
}

#[test]
fn the_drawn_polyline_is_value_at_every_step() {
    // 三种过渡各画一遍：界面上每一点的 y 都必须等于 `value_at` 换算出来的 y。
    for curve in [Curve::Linear, Curve::Hold, Curve::Exponential] {
        let curve_lane = lane(
            PARAM_GAIN,
            &[
                (0, -24.0, curve),
                (seconds_to_frames(0.5, RATE), -6.0, curve),
                (seconds_to_frames(1.0, RATE), -12.0, Curve::Linear),
            ],
        );
        let polyline = curve_polyline(&curve_lane, WIDTH, RATE, ZOOM, 32);
        assert_eq!(polyline.len(), 33, "{curve:?}：采样点数不对");

        for (tx, ty) in polyline {
            let frames = x_to_frames(tx * WIDTH, RATE, ZOOM);
            let expected = value_at(&curve_lane, frames).expect("曲线非空就该有值");
            let expected_y = value_to_y(expected, &curve_lane) / LANE_HEIGHT;
            assert!(
                (ty - expected_y).abs() < 1e-5,
                "{curve:?} 在 {frames} 帧画歪了：界面 {ty}，求值 {expected_y}"
            );
        }
    }
}

#[test]
fn an_empty_lane_has_nothing_to_draw() {
    let empty = lane(PARAM_GAIN, &[]);
    assert!(curve_polyline(&empty, WIDTH, RATE, ZOOM, 32).is_empty());
}

#[test]
fn hit_testing_uses_the_same_radius_as_the_points() {
    let xs = [0.0, 10.0, 40.0];
    assert_eq!(nearest_point_x(&xs, 11.0), Some(1), "最近的点应当命中");
    assert_eq!(
        nearest_point_x(&xs, 10.0 + HIT_RADIUS - 0.1),
        Some(1),
        "半径边缘内要命中"
    );
    assert_eq!(
        nearest_point_x(&xs, 10.0 + HIT_RADIUS + 0.1),
        None,
        "半径外不该命中"
    );
    assert_eq!(nearest_point_x(&xs, 100.0), None);
}

#[test]
fn value_and_y_round_trip_for_both_builtin_parameters() {
    for (param, values) in [
        (PARAM_GAIN, [-60.0, -6.0, 0.0, 12.0].as_slice()),
        (PARAM_PAN, [-1.0, -0.25, 0.0, 1.0].as_slice()),
    ] {
        let curve_lane = lane(param, &[]);
        for value in values {
            let y = value_to_y(*value, &curve_lane);
            let back = y_to_value(y, &curve_lane);
            assert!(
                (back - *value).abs() < 1e-4,
                "{param} 的 {value} 往返后成了 {back}"
            );
        }
    }
}

#[test]
fn frames_and_pixels_round_trip() {
    for frames in [0, 1, 12_345, 480_000] {
        let x = frames_to_x(frames, RATE, ZOOM);
        assert_eq!(x_to_frames(x, RATE, ZOOM), frames, "{frames} 帧点不回原位");
    }
}

#[test]
fn alt_drag_maps_vertical_position_to_three_curves() {
    let top = 8.0 + plot_height() * 0.1;
    let middle = 8.0 + plot_height() * 0.5;
    let bottom = 8.0 + plot_height() * 0.9;
    assert_eq!(curve_from_alt_y(top), Curve::Hold);
    assert_eq!(curve_from_alt_y(middle), Curve::Linear);
    assert_eq!(curve_from_alt_y(bottom), Curve::Exponential);
}

#[test]
fn slot_params_use_the_mixer_scale_and_the_neutral_value() {
    // 量程与混音器滑块一致：曲线画到顶就是滑块满格。
    let threshold = lane("threshold", &[(0, -18.0, Curve::Linear)]);
    assert_eq!(value_range(&threshold), (-60.0, 0.0));
    assert_eq!(
        default_value("threshold"),
        EffectParams::default().threshold_db,
        "新点要落在工程默认值上"
    );

    // EQ 段按 ±EQ_RANGE_DB，不能退化成「按现有点自适应」。
    let eq = lane("eq.3", &[(0, 0.0, Curve::Linear)]);
    assert_eq!(value_range(&eq), (-EQ_RANGE_DB, EQ_RANGE_DB));
    assert_eq!(param_label("eq.3"), "EQ 4", "段号从 1 数起");

    // 比率给 0 会让压限器算出 NaN，中立值必须在合法区间里。
    assert!(default_value("ratio") >= 1.0);
    assert_eq!(param_label("nonsense"), "参数", "认不出来的名字要有兜底");

    // 同名 `gain`：轨道级是推子（±60 dB），槽级是插件增益（±24 dB）。
    let mut slot_gain = lane("gain", &[(0, 0.0, Curve::Linear)]);
    slot_gain.target = ParamTarget::slot_param(7, 2, "gain");
    assert_eq!(value_range(&slot_gain), (-24.0, 24.0));
    assert_eq!(
        value_range(&lane("gain", &[])),
        (ngy_daw::project::MIN_GAIN_DB, ngy_daw::project::MAX_GAIN_DB)
    );
}

#[test]
fn an_unknown_parameter_gets_its_own_scale() {
    let curve_lane = lane(
        "eq.freq",
        &[(0, 100.0, Curve::Linear), (1000, 200.0, Curve::Linear)],
    );
    let (min, max) = value_range(&curve_lane);
    assert!(min < 100.0 && max > 200.0, "未知参数不该套增益的 dB 刻度");
    let y = value_to_y(150.0, &curve_lane);
    assert!((y_to_value(y, &curve_lane) - 150.0).abs() < 1e-3);
}
