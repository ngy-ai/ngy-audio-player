//! 片段内部的自绘预览：包络折线与淡化遮罩。
//!
//! 这两样都是「一串归一化坐标 → 一块 canvas」，抽出来是为了让 `clip_row` 只决定
//! 画不画、画多宽。求值（包络系数、淡化曲线）在 `ngy_daw` 里，这里不另写一套。

use gpui_kit::*;

use ngy_daw::project::{Clip, FadeCurve, MAX_ENVELOPE};

use super::fade::fade_cover_polygon;
use super::types::FadeEdge;

/// 把包络采样成归一化折线：x 是片段内进度 0..1，y 是画布高度比例。
///
/// 采样而不是直连控制点：两端之外按端点值延展，折线也得跟着画到片段两头，
/// 否则一条只在中间有点的包络看起来像条悬空的短线。
pub(super) fn envelope_polyline(clip: &Clip, steps: usize) -> Vec<(f32, f32)> {
    let length = clip.length.max(1) as f32;
    let mut points = Vec::with_capacity(steps + 1);
    for index in 0..=steps {
        let t = index as f32 / steps as f32;
        let gain = clip
            .envelope_factor((t * length) as u64)
            .clamp(0.0, MAX_ENVELOPE);
        // 1.0（不增不减）画在正中，上限在顶、静音在底。
        points.push((t, 1.0 - gain / MAX_ENVELOPE));
    }
    points
}

/// 包络折线的 canvas：一条 1px 的线。
pub(super) fn envelope_line(polyline: Vec<(f32, f32)>, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            let mut builder = PathBuilder::stroke(px(1.0));
            for (index, (x, y)) in polyline.iter().enumerate() {
                let at = point(
                    bounds.origin.x + px(width * x),
                    bounds.origin.y + px(height * y),
                );
                if index == 0 {
                    builder.move_to(at);
                } else {
                    builder.line_to(at);
                }
            }
            // 空路径（片段太窄、点全落在同一处）会返回 Err，跳过即可。
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .absolute()
    .size_full()
}

/// 淡化区里的遮罩：把**曲线上方**刷成背景色，露出来的边就是实际衰减曲线。
///
/// 早先用一层线性渐变代替斜边，等功率与 S 曲线都会被画成直线，看起来和听到的
/// 衰减对不上。这里按 [`fade_cover_polygon`] 逐点围成多边形再填色，
/// 和混音共用 `FadeCurve::gain`，界面不会再有自己的插值。
pub(super) fn fade_mask(
    id: String,
    edge: FadeEdge,
    width: f32,
    curve: FadeCurve,
    color: Hsla,
) -> impl IntoElement {
    // 每 2 像素一个采样点就足够顺滑；上限 48 点，几十像素的淡化不必几百个顶点。
    let steps = ((width / 2.0) as usize).clamp(8, 48);
    let polygon = fade_cover_polygon(curve, edge, steps);

    let mut mask = div()
        .id(id)
        // 测试窗口按 id 找这块遮罩，断言它只盖在淡化区内。
        .test_support()
        .absolute()
        .top(px(0.0))
        .w(px(width))
        .h_full();
    mask = match edge {
        FadeEdge::In => mask.left(px(0.0)),
        FadeEdge::Out => mask.right(px(0.0)),
    };
    mask.child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                let mut builder = PathBuilder::fill();
                for (index, (x, y)) in polygon.iter().enumerate() {
                    let at = point(
                        bounds.origin.x + px(width * x),
                        bounds.origin.y + px(height * y),
                    );
                    if index == 0 {
                        builder.move_to(at);
                    } else {
                        builder.line_to(at);
                    }
                }
                builder.close();
                // 片段太窄时多边形可能退化，`build` 返回 Err，跳过即可。
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .absolute()
        .size_full(),
    )
}
