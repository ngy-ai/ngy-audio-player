//! 频谱蒙版：用户用笔刷涂出来的 0..1 覆盖度，和网格同形。
//!
//! 涂的是「这块要不要处理」，不是「处理成什么」：同一个蒙版既能拿去插值重建，
//! 也能拿去衰减或者静音。覆盖度带羽化，边缘不会出现硬台阶 —— 硬边在频域就是
//! 一条无限长的旁瓣，听感上是「修完多了一圈金属声」。

use super::Grid;

/// 笔刷这次是往蒙版上加，还是擦掉。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintMode {
    Paint,
    Erase,
}

/// 笔刷形状与力度。半径分别按帧和 bin 给：界面上是一块椭圆（时间宽、频率窄）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brush {
    pub radius_frames: f32,
    pub radius_bins: f32,
    /// 边缘软化比例，0 = 硬边，1 = 从中心一路淡到边缘。
    pub feather: f32,
    /// 0..1，决定蒙版最高能涂到多少覆盖度。
    pub strength: f32,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            radius_frames: 3.0,
            radius_bins: 8.0,
            feather: 0.5,
            strength: 1.0,
        }
    }
}

impl Brush {
    /// 笔画沿时间方向的采样间距（帧）。
    ///
    /// 按**半径**的 1/4 取，保证相邻印子有重叠；按 bin 方向要等比例放大，
    /// 否则时间方向涂成一串断点（频率方向反而叠了几十层）。
    fn step(self) -> f32 {
        (self.radius_frames.min(self.radius_bins) * 0.25).clamp(0.5, 4.0)
    }

    /// 与 [`Self::step`] 对应的频率方向间距。
    fn step_bins(self) -> f32 {
        self.step() * self.radius_bins.max(0.5) / self.radius_frames.max(0.5)
    }
}

/// 蒙版里被涂到的矩形范围（`end` 不含）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskBounds {
    pub frame_start: usize,
    pub frame_end: usize,
    pub bin_start: usize,
    pub bin_end: usize,
}

impl MaskBounds {
    pub fn frames(&self) -> usize {
        self.frame_end.saturating_sub(self.frame_start)
    }

    pub fn bins(&self) -> usize {
        self.bin_end.saturating_sub(self.bin_start)
    }
}

/// 整条曲目的蒙版。
///
/// 单元格按需分配：只分析不编辑的曲目不该先吃掉几十 MB。
#[derive(Clone, Debug)]
pub struct Mask {
    frames: usize,
    bins: usize,
    cells: Vec<u8>,
    bounds: Option<MaskBounds>,
}

impl Mask {
    pub fn new(frames: usize, bins: usize) -> Self {
        Self {
            frames,
            bins: bins.max(1),
            cells: Vec::new(),
            bounds: None,
        }
    }

    pub fn for_grid(grid: &Grid) -> Self {
        Self::new(grid.frames, grid.bins())
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn bins(&self) -> usize {
        self.bins
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.is_none()
    }

    pub fn bounds(&self) -> Option<MaskBounds> {
        self.bounds
    }

    pub fn coverage(&self, frame: usize, bin: usize) -> f32 {
        if let Some(bounds) = self.bounds
            && (frame < bounds.frame_start
                || frame >= bounds.frame_end
                || bin < bounds.bin_start
                || bin >= bounds.bin_end)
        {
            return 0.0;
        }
        self.cells
            .get(frame * self.bins + bin)
            .map(|value| *value as f32 / 255.0)
            .unwrap_or(0.0)
    }

    /// 清空。下次涂之前不会重新分配 —— 撤销一条笔画之后马上还要再涂。
    pub fn clear(&mut self) {
        self.cells.fill(0);
        self.bounds = None;
    }

    /// 一笔：从 `from` 到 `to`，中间按笔刷半径补点。
    pub fn stroke(&mut self, from: (f32, f32), to: (f32, f32), brush: Brush, mode: PaintMode) {
        let (from_frame, from_bin) = from;
        let (to_frame, to_bin) = to;
        let df = to_frame - from_frame;
        let db = to_bin - from_bin;
        let steps = (df.abs() / brush.step())
            .max(db.abs() / brush.step_bins())
            .ceil()
            .clamp(1.0, 8192.0) as usize;
        for index in 0..=steps {
            let t = index as f32 / steps as f32;
            self.stamp(from_frame + df * t, from_bin + db * t, brush, mode);
        }
    }

    /// 一个笔刷印子。
    pub fn stamp(&mut self, frame: f32, bin: f32, brush: Brush, mode: PaintMode) {
        if self.frames == 0 || brush.strength <= 0.0 {
            return;
        }
        self.ensure_cells();

        let radius_frames = brush.radius_frames.max(0.5);
        let radius_bins = brush.radius_bins.max(0.5);
        let frame_start = (frame - radius_frames).floor().max(0.0) as usize;
        let frame_end =
            ((frame + radius_frames).ceil() as i64 + 1).clamp(0, self.frames as i64) as usize;
        let bin_start = (bin - radius_bins).floor().max(0.0) as usize;
        let bin_end = ((bin + radius_bins).ceil() as i64 + 1).clamp(0, self.bins as i64) as usize;
        if frame_start >= frame_end || bin_start >= bin_end {
            return;
        }

        let inner = (1.0 - brush.feather).clamp(0.0, 1.0);
        let strength = (brush.strength * 255.0).clamp(0.0, 255.0);
        let mut touched = false;

        for f in frame_start..frame_end {
            for b in bin_start..bin_end {
                let df = (f as f32 + 0.5 - frame) / radius_frames;
                let db = (b as f32 + 0.5 - bin) / radius_bins;
                let distance = (df * df + db * db).sqrt();
                if distance > 1.0 {
                    continue;
                }
                let falloff = if distance <= inner {
                    1.0
                } else {
                    smoothstep(1.0 - (distance - inner) / (1.0 - inner).max(1e-3))
                };
                let value = (falloff * strength).round() as u8;
                touched |= self.paint_cell(f, b, value, mode);
            }
        }

        if touched {
            self.grow_bounds(frame_start, frame_end, bin_start, bin_end);
        }
    }

    /// 矩形选区：整块一次涂满，边缘按 `brush.feather` 线性羽化。
    ///
    /// 框选在频谱上比笔刷画得准，也更快——点一下「爆音」那一小块就够了。
    pub fn rect(&mut self, from: (f32, f32), to: (f32, f32), brush: Brush, mode: PaintMode) {
        if self.frames == 0 || brush.strength <= 0.0 {
            return;
        }
        self.ensure_cells();

        let (f0, f1) = ordered(from.0, to.0);
        let (b0, b1) = ordered(from.1, to.1);
        let f0 = f0.max(0.0);
        let b0 = b0.max(0.0);
        let f1 = f1.min(self.frames as f32);
        let b1 = b1.min(self.bins as f32);
        // 太窄的一下算误触，别在图上留个小点。
        if f1 - f0 < 1.0 || b1 - b0 < 1.0 {
            return;
        }

        let feather = brush.feather.clamp(0.0, 1.0);
        let ramp_frames = (f1 - f0) * 0.5 * feather;
        let ramp_bins = (b1 - b0) * 0.5 * feather;
        let strength = (brush.strength * 255.0).clamp(0.0, 255.0);

        let frame_start = f0.floor() as usize;
        let frame_end = (f1.ceil() as usize).min(self.frames);
        let bin_start = b0.floor() as usize;
        let bin_end = (b1.ceil() as usize).min(self.bins);

        let mut touched = false;
        for f in frame_start..frame_end {
            let across = ramp(f as f32 + 0.5, f0, f1, ramp_frames);
            for b in bin_start..bin_end {
                let cover = across.min(ramp(b as f32 + 0.5, b0, b1, ramp_bins));
                let value = (cover * strength).round() as u8;
                touched |= self.paint_cell(f, b, value, mode);
            }
        }

        if touched {
            self.grow_bounds(frame_start, frame_end, bin_start, bin_end);
        }
    }

    /// 往一个格子里上色或擦掉。返回是否真的变了。
    fn paint_cell(&mut self, frame: usize, bin: usize, value: u8, mode: PaintMode) -> bool {
        if value == 0 {
            return false;
        }
        let cell = &mut self.cells[frame * self.bins + bin];
        match mode {
            PaintMode::Paint => {
                if value > *cell {
                    *cell = value;
                    return true;
                }
            }
            PaintMode::Erase => {
                if *cell > 0 {
                    *cell = cell.saturating_sub(value);
                    return true;
                }
            }
        }
        false
    }

    fn ensure_cells(&mut self) {
        if self.cells.len() != self.frames * self.bins {
            self.cells = vec![0; self.frames * self.bins];
            self.bounds = None;
        }
    }

    fn grow_bounds(
        &mut self,
        frame_start: usize,
        frame_end: usize,
        bin_start: usize,
        bin_end: usize,
    ) {
        self.bounds = Some(match self.bounds {
            Some(bounds) => MaskBounds {
                frame_start: bounds.frame_start.min(frame_start),
                frame_end: bounds.frame_end.max(frame_end),
                bin_start: bounds.bin_start.min(bin_start),
                bin_end: bounds.bin_end.max(bin_end),
            },
            None => MaskBounds {
                frame_start,
                frame_end,
                bin_start,
                bin_end,
            },
        });
    }
}

/// 平滑过渡：0 → 0、1 → 1，中间没有折角。
fn smoothstep(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    value * value * (3.0 - 2.0 * value)
}

fn ordered(a: f32, b: f32) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// 到矩形边界的线性坡度。`feather` 是坡度宽度，0 表示硬边。
fn ramp(x: f32, lo: f32, hi: f32, feather: f32) -> f32 {
    if feather <= 0.0 {
        return 1.0;
    }
    ((x - lo) / feather).min((hi - x) / feather).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brush() -> Brush {
        Brush {
            radius_frames: 4.0,
            radius_bins: 4.0,
            feather: 0.0,
            strength: 1.0,
        }
    }

    #[test]
    fn stamp_fills_the_centre_and_leaves_the_outside_alone() {
        let mut mask = Mask::new(64, 64);
        mask.stamp(32.0, 32.0, brush(), PaintMode::Paint);
        assert!(mask.coverage(32, 32) > 0.99);
        assert!(mask.coverage(32, 29) > 0.9);
        assert_eq!(mask.coverage(32, 10), 0.0);
        assert_eq!(mask.coverage(0, 0), 0.0);
        assert!(!mask.is_empty());
    }

    #[test]
    fn feather_makes_the_edge_softer() {
        let mut hard = Mask::new(64, 64);
        let mut soft = Mask::new(64, 64);
        hard.stamp(32.0, 32.0, brush(), PaintMode::Paint);
        soft.stamp(
            32.0,
            32.0,
            Brush {
                feather: 1.0,
                ..brush()
            },
            PaintMode::Paint,
        );
        // 距中心 3.5 个 bin：硬边几乎满，羽化后明显更淡。
        assert!(soft.coverage(32, 35) < hard.coverage(32, 35) * 0.8);
        assert!(soft.coverage(32, 32) > 0.9);
    }

    #[test]
    fn erase_removes_paint() {
        let mut mask = Mask::new(32, 32);
        mask.stamp(16.0, 16.0, brush(), PaintMode::Paint);
        mask.stamp(16.0, 16.0, brush(), PaintMode::Erase);
        assert!(mask.coverage(16, 16) < 0.01);
        // 擦过以后范围仍然记着（外圈没擦干净），清空才归零。
        mask.clear();
        assert!(mask.is_empty());
        assert_eq!(mask.coverage(16, 16), 0.0);
    }

    #[test]
    fn bounds_cover_the_painted_area() {
        let mut mask = Mask::new(128, 128);
        mask.stamp(20.0, 30.0, brush(), PaintMode::Paint);
        mask.stamp(60.0, 90.0, brush(), PaintMode::Paint);
        let bounds = mask.bounds().expect("涂过就有范围");
        assert!(bounds.frame_start <= 16 && bounds.frame_end >= 60);
        assert!(bounds.bin_start <= 26 && bounds.bin_end >= 90);
    }

    #[test]
    fn stroke_is_continuous() {
        let mut mask = Mask::new(256, 256);
        mask.stroke((10.0, 10.0), (200.0, 200.0), brush(), PaintMode::Paint);
        // 对角线上每 20 个点都必须被涂到，不能是一串断点。
        for step in 0..=10 {
            let at = 10 + step * 19;
            assert!(mask.coverage(at, at) > 0.5, "第 {step} 个点没接上");
        }
    }

    /// 拖一笔长线时，印子的间距必须按半径算，而不是按「几个半径」算 ——
    /// 后者会让长笔画涂成一串断续的竖条（缩小看时整条都消失）。
    #[test]
    fn long_stroke_leaves_no_gaps() {
        let mut mask = Mask::new(2048, 64);
        let brush = Brush {
            radius_frames: 3.0,
            radius_bins: 10.0,
            feather: 0.0,
            strength: 1.0,
        };
        mask.stroke((5.0, 32.0), (1500.0, 32.0), brush, PaintMode::Paint);
        for frame in 5..=1500 {
            assert!(mask.coverage(frame, 32) > 0.9, "第 {frame} 帧漏了");
        }
    }

    #[test]
    fn rect_fills_the_box_and_feathers_only_the_edge() {
        let mut mask = Mask::new(200, 40);
        let brush = Brush {
            radius_frames: 4.0,
            radius_bins: 4.0,
            feather: 0.5,
            strength: 1.0,
        };
        mask.rect((20.0, 10.0), (60.0, 20.0), brush, PaintMode::Paint);

        assert!(mask.coverage(40, 15) > 0.99, "框内部要涂满");
        let edge = mask.coverage(21, 15);
        assert!(edge > 0.02 && edge < 0.7, "边缘没有羽化：{edge}");
        assert_eq!(mask.coverage(19, 15), 0.0, "框外不该有东西");
        assert_eq!(mask.coverage(40, 9), 0.0, "框外不该有东西");

        // 反着拉框结果一样。
        let mut mirrored = Mask::new(200, 40);
        mirrored.rect((60.0, 20.0), (20.0, 10.0), brush, PaintMode::Paint);
        assert!((mirrored.coverage(40, 15) - mask.coverage(40, 15)).abs() < 0.02);
    }

    #[test]
    fn rect_erase_clears_the_box() {
        let mut mask = Mask::new(64, 64);
        let solid = Brush {
            feather: 0.0,
            ..brush()
        };
        mask.rect((10.0, 10.0), (40.0, 40.0), solid, PaintMode::Paint);
        assert!(mask.coverage(25, 25) > 0.9);
        mask.rect((20.0, 20.0), (30.0, 30.0), solid, PaintMode::Erase);
        assert_eq!(mask.coverage(25, 25), 0.0, "擦除没清干净");
        assert!(mask.coverage(12, 12) > 0.5, "框外的部分被误伤");
    }

    #[test]
    fn strength_scales_the_coverage() {
        let mut mask = Mask::new(32, 32);
        mask.stamp(
            16.0,
            16.0,
            Brush {
                strength: 0.4,
                ..brush()
            },
            PaintMode::Paint,
        );
        let coverage = mask.coverage(16, 16);
        assert!((coverage - 0.4).abs() < 0.02, "实际 {coverage}");
    }
}
