//! 鼠标交互：把窗口坐标换成帧 / bin，交给蒙版去涂。
//!
//! 笔刷是「按下起一笔、拖动接着涂、松开结束」；框选是「按下记角、拖动拉框、
//! 松手一次涂满」。滚轮平移，Ctrl + 滚轮以指针下的时刻为锚点缩放 —— 缩放时
//! 「手底下那个声音」不能跑掉，否则没法边听边对准。

use gpui_kit::*;

use ngy_audio_engine::spectral::PaintMode;

use super::{MIN_SPAN, MaskStep, RectDrag, SpectralPanel, Stroke, Tool};

impl SpectralPanel {
    /// 窗口坐标 → 画布局部坐标。落在画布外就当没点。
    fn local(&self, position: Point<Pixels>) -> Option<(f32, f32)> {
        let (origin_x, origin_y, width, height) = self.bounds.get();
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let x = f32::from(position.x) - origin_x;
        let y = f32::from(position.y) - origin_y;
        (x >= 0.0 && x <= width && y >= 0.0 && y <= height).then_some((x, y))
    }

    /// 同上，但夹进画布：拉框拖到外面时要贴着边继续，不能卡住。
    fn local_clamped(&self, position: Point<Pixels>) -> Option<(f32, f32)> {
        let (origin_x, origin_y, width, height) = self.bounds.get();
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let x = f32::from(position.x) - origin_x;
        let y = f32::from(position.y) - origin_y;
        Some((x.clamp(0.0, width), y.clamp(0.0, height)))
    }

    pub(super) fn press(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((x, y)) = self.local(position) else {
            return;
        };
        let Some(grid) = self.grid().copied() else {
            return;
        };
        if self.tool == Tool::Rect {
            self.rect_drag = Some(RectDrag {
                from: (x, y),
                to: (x, y),
            });
            cx.notify();
            return;
        }
        let view = self.view();
        let frame = view.frame_at_x(x, &grid);
        let bin = view.bin_at(y, &grid);
        let brush = self.brush_at(y, cx);

        self.mask.stamp(frame, bin, brush, self.paint);
        self.history.push(MaskStep::Stroke(Stroke {
            points: vec![(frame, bin)],
            brush,
            mode: self.paint,
        }));
        self.painting = true;
        self.last = Some((frame, bin));
        self.mask_version += 1;
        cx.notify();
    }

    pub(super) fn drag(&mut self, position: Point<Pixels>, pressed: bool, cx: &mut Context<Self>) {
        if self.rect_drag.is_some() {
            if !pressed {
                self.release(cx);
                return;
            }
            // 拖到画布外不算「没点」：贴着边继续拉，框跟着边缘走。
            let Some(point) = self.local_clamped(position) else {
                return;
            };
            if let Some(drag) = &mut self.rect_drag {
                drag.to = point;
            }
            cx.notify();
            return;
        }
        if !self.painting {
            return;
        }
        // 拖到窗口外再松手时收不到 mouse_up，这里兜一次底。
        if !pressed {
            self.release(cx);
            return;
        }
        let Some((x, y)) = self.local(position) else {
            return;
        };
        let Some(grid) = self.grid().copied() else {
            return;
        };
        let view = self.view();
        let point = (view.frame_at_x(x, &grid), view.bin_at(y, &grid));
        let Some(last) = self.last else {
            self.last = Some(point);
            return;
        };
        if (point.0 - last.0).abs() < 0.15 && (point.1 - last.1).abs() < 0.15 {
            return;
        }

        let Some(MaskStep::Stroke(stroke)) = self.history.last_mut() else {
            return;
        };
        self.mask.stroke(last, point, stroke.brush, stroke.mode);
        stroke.points.push(point);
        self.last = Some(point);
        self.mask_version += 1;
        cx.notify();
    }

    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.rect_drag.take() {
            self.commit_rect(drag, cx);
            cx.notify();
            return;
        }
        if !self.painting {
            return;
        }
        self.painting = false;
        self.last = None;
        cx.notify();
    }

    /// 松手：把框换成帧 / bin，一次涂满。
    fn commit_rect(&mut self, drag: RectDrag, cx: &mut Context<Self>) {
        let Some(grid) = self.grid().copied() else {
            return;
        };
        let view = self.view();
        let from = (
            view.frame_at_x(drag.from.0, &grid),
            view.bin_at(drag.from.1, &grid),
        );
        let to = (
            view.frame_at_x(drag.to.0, &grid),
            view.bin_at(drag.to.1, &grid),
        );
        // 一个像素都没拖动就松手，那是误点，不该在图上留个框。
        if (drag.to.0 - drag.from.0).abs() < 3.0 && (drag.to.1 - drag.from.1).abs() < 3.0 {
            return;
        }
        // 半径对矩形没用（只有羽化和力度起作用），按起点取一份设置就行。
        let brush = self.brush_at(drag.from.1, cx);
        self.mask.rect(from, to, brush, self.paint);
        self.history.push(MaskStep::Rect {
            from,
            to,
            brush,
            mode: self.paint,
        });
        self.mask_version += 1;
    }

    pub(super) fn wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let Some((x, _)) = self.local(event.position) else {
            return;
        };
        let delta = match event.delta {
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / 40.0,
            ScrollDelta::Lines(delta) => delta.y,
        };
        if delta == 0.0 {
            return;
        }

        let width = self.bounds.get().2.max(1.0);
        let ratio = (x / width).clamp(0.0, 1.0) as f64;
        if event.modifiers.control || event.modifiers.platform {
            let anchor = self.view_start + ratio * self.view_span;
            let factor = if delta > 0.0 { 1.0 / 1.3 } else { 1.3 };
            let duration = self.duration().max(MIN_SPAN);
            let span = (self.view_span * factor).clamp(MIN_SPAN, duration);
            self.view_span = span;
            self.view_start = anchor - ratio * span;
        } else {
            self.view_start -= delta as f64 * self.view_span * 0.15;
        }
        self.clamp_view();
        cx.notify();
    }

    /// 缩放按钮：以视口中心为锚点。
    pub(super) fn zoom(&mut self, factor: f64, cx: &mut Context<Self>) {
        let duration = self.duration().max(MIN_SPAN);
        let anchor = self.view_start + self.view_span * 0.5;
        let span = (self.view_span * factor).clamp(MIN_SPAN, duration);
        self.view_span = span;
        self.view_start = anchor - span * 0.5;
        self.clamp_view();
        cx.notify();
    }

    /// 整曲铺满。整曲时一帧不到一个像素，只能看个大概。
    pub(super) fn fit(&mut self, cx: &mut Context<Self>) {
        let duration = self.duration().max(MIN_SPAN);
        self.view_start = 0.0;
        self.view_span = duration;
        cx.notify();
    }

    /// 跳到播放头附近，方便「听到问题 → 立刻修」。
    pub(super) fn follow_playhead(&mut self, seconds: f64, cx: &mut Context<Self>) {
        if seconds < self.view_start || seconds > self.view_start + self.view_span {
            self.view_start = (seconds - self.view_span * 0.5).max(0.0);
            self.clamp_view();
            cx.notify();
        }
    }

    pub(super) fn set_paint(&mut self, mode: PaintMode, cx: &mut Context<Self>) {
        self.paint = mode;
        cx.notify();
    }
}
