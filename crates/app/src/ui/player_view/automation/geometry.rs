//! 子轨道的纯几何：帧 ↔ 像素、值 ↔ 高度、命中半径、曲线采样。
//!
//! 这里不碰 GPUI 元素，全部是可单测的纯函数。曲线采样调的是
//! [`ngy_daw::automation::value_at`]，界面不另写插值。

use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN, value_at};
use ngy_daw::project::{AutomationLane, Curve, MAX_GAIN_DB, MIN_GAIN_DB};
use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

/// 一条子轨道的高度。轨道头与画布必须用同一个值，否则两列从第二条轨起错行。
pub(crate) const LANE_HEIGHT: f32 = 60.0;
/// 点的命中半径。点画成直径 `2 × HIT_RADIUS`，选中与命中测试都用这一个常量。
pub(crate) const HIT_RADIUS: f32 = 5.0;
/// 绘图区上下留白，点贴到边框上会被裁掉一半。
const PLOT_PAD: f32 = 8.0;

/// 绘图区净高。
pub(super) fn plot_height() -> f32 {
    LANE_HEIGHT - PLOT_PAD * 2.0
}

pub(super) fn frames_to_x(frames: Frames, rate: u32, zoom: f32) -> f32 {
    frames_to_seconds(frames, rate) as f32 * zoom
}

pub(super) fn x_to_frames(x: f32, rate: u32, zoom: f32) -> Frames {
    seconds_to_frames((x.max(0.0) / zoom.max(1.0)) as f64, rate)
}

/// 这个参数在子轨道里画成多高的一段。增益用推子同一套 dB 范围，声像固定 ±1，
/// 其它参数按现有点自适应：没见过的参数不该被硬塞进增益的刻度里。
pub(super) fn value_range(lane: &AutomationLane) -> (f32, f32) {
    match lane.target.param_id.as_str() {
        PARAM_GAIN => (MIN_GAIN_DB, MAX_GAIN_DB),
        PARAM_PAN => (-1.0, 1.0),
        _ => {
            let mut min = f32::INFINITY;
            let mut max = f32::NEG_INFINITY;
            for point in &lane.points {
                min = min.min(point.value);
                max = max.max(point.value);
            }
            if !min.is_finite() || !max.is_finite() {
                return (-1.0, 1.0);
            }
            let pad = ((max - min) * 0.1).max(0.5);
            (min - pad, max + pad)
        }
    }
}

/// 值 → 子轨道内的像素 y（0 在顶）。
pub(super) fn value_to_y(value: f32, lane: &AutomationLane) -> f32 {
    let (min, max) = value_range(lane);
    let t = ((value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
    PLOT_PAD + (1.0 - t) * plot_height()
}

/// 像素 y → 值，`value_to_y` 的逆运算。
pub(super) fn y_to_value(y: f32, lane: &AutomationLane) -> f32 {
    let (min, max) = value_range(lane);
    let t = (1.0 - (y - PLOT_PAD) / plot_height().max(1e-6)).clamp(0.0, 1.0);
    min + t * (max - min)
}

/// 把曲线采样成归一化折线：x 是画布宽度比例，y 是子轨道高度比例。
///
/// 每个横坐标都换算成工程帧后再交给 `value_at`，所以线性 / 阶跃 / 指数三种
/// 过渡在界面上和离线渲染里是同一条线。`Hold` 的台阶会因为在离散像素上采样
/// 出现最多两像素的斜边，这是采样的分辨率，不是另一套插值。
pub(super) fn curve_polyline(
    lane: &AutomationLane,
    width_px: f32,
    rate: u32,
    zoom: f32,
    steps: usize,
) -> Vec<(f32, f32)> {
    if lane.points.is_empty() || width_px <= 0.0 || steps == 0 {
        return Vec::new();
    }
    let (min, max) = value_range(lane);
    let span = (max - min).max(1e-6);
    let mut out = Vec::with_capacity(steps + 1);
    for index in 0..=steps {
        let tx = index as f32 / steps as f32;
        let frames = x_to_frames(tx * width_px, rate, zoom);
        let value = value_at(lane, frames).unwrap_or(min);
        let y = PLOT_PAD + (1.0 - ((value - min) / span).clamp(0.0, 1.0)) * plot_height();
        out.push((tx, y / LANE_HEIGHT));
    }
    out
}

/// 找离鼠标最近的点的下标。半径外的点不算命中；命中半径与点的绘制尺寸同源。
pub(super) fn nearest_point_x(xs: &[f32], x: f32) -> Option<usize> {
    xs.iter()
        .enumerate()
        .filter(|(_, at)| (**at - x).abs() <= HIT_RADIUS)
        .min_by(|(_, a), (_, b)| (**a - x).abs().total_cmp(&(**b - x).abs()))
        .map(|(index, _)| index)
}

/// Alt 拖动改曲率：上 / 中 / 下三段分别对应阶跃 / 线性 / 指数。
///
/// `Curve` 只有三种离散取值，没有连续的「张力」可调，所以把纵向位置映射成
/// 三选一，比按位移量循环（拖一下连跳好几档）更好控制。
pub(super) fn curve_from_alt_y(y: f32) -> Curve {
    let t = ((y - PLOT_PAD) / plot_height().max(1e-6)).clamp(0.0, 1.0);
    if t < 1.0 / 3.0 {
        Curve::Hold
    } else if t < 2.0 / 3.0 {
        Curve::Linear
    } else {
        Curve::Exponential
    }
}

pub(super) fn param_label(param: &str) -> &'static str {
    match param {
        PARAM_GAIN => "增益",
        PARAM_PAN => "声像",
        _ => "参数",
    }
}

pub(super) fn curve_label(curve: Curve) -> &'static str {
    match curve {
        Curve::Linear => "线性",
        Curve::Hold => "阶跃",
        Curve::Exponential => "指数",
    }
}

/// 曲线上还没有值时，新点落在这个参数的中立值上。
///
/// 目前支持的增益（0 dB）与声像（居中）中立值都是 0；参数留着是为了以后接
/// 效果槽参数时不用改所有调用点。
pub(super) fn default_value(_param: &str) -> f32 {
    0.0
}
