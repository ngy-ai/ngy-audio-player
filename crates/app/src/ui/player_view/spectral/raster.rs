//! 频谱位图：把帧 × bin 的 dB 画成一张 RGBA 图。
//!
//! GPUI 没有逐点绘制，频谱这种几万个数据点的东西只能先画成位图再贴上去。
//! 三件事决定了这里的做法：
//!
//! * **缩小要取最大值**：一首 4 分钟的歌有 2 万多帧，而画布只有一千多列。
//!   按平均池化会把点击声、爆音这类瞬态平均没了 —— 而修复要修的正是它们。
//! * **上色用固定色标**：`-110..0 dBFS` 映射到一条紫 → 橙 → 白的色带，
//!   和背景主题无关，深浅模式下频谱都读得出来。
//! * **基准图要缓存**：频谱部分只随视口变化，蒙版是每拖一下就变的东西，
//!   两者分开算，涂抹时才不会每次都重做几十万次池化。

use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{Frame, Rgba, RgbaImage};

use ngy_audio_engine::spectral::{Mask, Spectrogram};

use super::{SpectralPanel, View};

/// 色标：紫 → 品红 → 橙 → 米白。
const STOPS: [(f32, [u8; 3]); 6] = [
    (0.00, [10, 9, 24]),
    (0.30, [44, 22, 86]),
    (0.50, [104, 30, 110]),
    (0.68, [168, 44, 92]),
    (0.85, [224, 76, 58]),
    (1.00, [252, 238, 190]),
];

/// 蒙版的红色叠加浓度。
const MASK_ALPHA: f32 = 0.62;

impl SpectralPanel {
    /// 按需要重建位图。尺寸或视口变了才重画频谱，只有蒙版变了就只重贴蒙版。
    pub(super) fn ensure_image(&mut self, width: u32, height: u32) {
        let Some(spectrogram) = self.spectrogram.as_ref() else {
            return;
        };
        if width == 0 || height == 0 {
            return;
        }
        let view = View {
            start: self.view_start,
            span: self.view_span,
            width: width as f32,
            height: height as f32,
            min_hz: 24.0,
            max_hz: spectrogram.grid.nyquist().min(20_000.0),
        };

        let base_key = (
            width,
            height,
            self.view_start.to_bits(),
            self.view_span.to_bits(),
        );
        if self.base_key != Some(base_key) || self.base.is_none() {
            self.base = Some(build(spectrogram, &view, width, height));
            self.base_key = Some(base_key);
        }

        let key = (
            base_key.0,
            base_key.1,
            base_key.2,
            base_key.3,
            self.mask_version,
        );
        if self.image_key == Some(key) {
            return;
        }

        let Some(mut raster) = self.base.clone() else {
            return;
        };
        overlay(&mut raster, spectrogram, &view, &self.mask);
        self.image = Some(to_render_image(raster));
        self.image_key = Some(key);
    }
}

/// 频谱本体。
pub(super) fn build(spectrogram: &Spectrogram, view: &View, width: u32, height: u32) -> RgbaImage {
    let grid = &spectrogram.grid;
    let bins = grid.bins();
    let columns = pool_columns(spectrogram, view, width as usize, bins);
    let mut image = RgbaImage::new(width, height);

    for y in 0..height {
        // 对数频率轴：一行可能跨好几个 bin，取最大，窄带音才不会被跳过。
        let high = grid.bin_at(view.hz_at(y as f32));
        let low = grid.bin_at(view.hz_at(y as f32 + 1.0));
        let from = low.floor().max(0.0) as usize;
        let to = ((high.ceil() as usize) + 1).min(bins).max(from + 1);
        for x in 0..width {
            let column = &columns[x as usize * bins..(x as usize + 1) * bins];
            let level = column[from..to.min(bins)]
                .iter()
                .fold(0u8, |level, value| level.max(*value));
            image.put_pixel(x, y, Rgba(colour(level as f32 / 255.0)));
        }
    }
    image
}

/// 每一列按帧池化后的频谱（`width * bins`）。
fn pool_columns(spectrogram: &Spectrogram, view: &View, width: usize, bins: usize) -> Vec<u8> {
    let grid = &spectrogram.grid;
    let mut columns = vec![0u8; width * bins];
    for x in 0..width {
        let from = grid.frame_at(view.start + x as f64 / width as f64 * view.span);
        let to = grid.frame_at(view.start + (x + 1) as f64 / width as f64 * view.span);
        let column = &mut columns[x * bins..(x + 1) * bins];
        if to - from <= 1.0 {
            let frame = from.round().max(0.0) as usize;
            if frame < grid.frames {
                for (bin, slot) in column.iter_mut().enumerate() {
                    *slot = spectrogram.level(frame, bin);
                }
            }
            continue;
        }
        let start = from.floor().max(0.0) as usize;
        let end = (to.ceil() as usize).min(grid.frames);
        for frame in start..end {
            for (bin, slot) in column.iter_mut().enumerate() {
                *slot = (*slot).max(spectrogram.level(frame, bin));
            }
        }
    }
    columns
}

/// 把蒙版染成半透明红色盖在频谱上。
///
/// 从蒙版一侧往像素一侧映射，而不是反过来逐像素采样：蒙版的分辨率通常比屏幕
/// 高一个数量级以上，逐像素采样会让缩放时的窄条整条消失（采样恰好跳过它）。
/// 这里按「每个像素取覆盖度最大值」聚合，代价只与涂过的范围成正比。
pub(super) fn overlay(raster: &mut RgbaImage, spectrogram: &Spectrogram, view: &View, mask: &Mask) {
    let Some(bounds) = mask.bounds() else {
        return;
    };
    let grid = &spectrogram.grid;
    let (width, height) = raster.dimensions();
    if width == 0 || height == 0 {
        return;
    }

    let mut coverage = vec![0u8; width as usize * height as usize];
    let mut touched = false;
    let view_end = view.start + view.span;

    for frame in bounds.frame_start..bounds.frame_end.min(grid.frames) {
        let seconds = grid.time_of(frame as f32);
        if seconds < view.start || seconds > view_end {
            continue;
        }
        let x = (view.x_of(seconds) as i32).clamp(0, width as i32 - 1) as usize;
        for bin in bounds.bin_start..bounds.bin_end.min(grid.bins()) {
            let value = mask.coverage(frame, bin);
            if value <= 0.01 {
                continue;
            }
            let hz = grid.hz_of(bin as f32);
            if hz < view.min_hz || hz > view.max_hz {
                continue;
            }
            let y = (view.y_of(hz) as i32).clamp(0, height as i32 - 1) as usize;
            let slot = &mut coverage[y * width as usize + x];
            *slot = (*slot).max((value * 255.0) as u8);
            touched = true;
        }
    }

    if !touched {
        return;
    }
    for y in 0..height {
        for x in 0..width {
            let value = coverage[(y * width + x) as usize];
            if value == 0 {
                continue;
            }
            let blend = value as f32 / 255.0 * MASK_ALPHA;
            let pixel = raster.get_pixel_mut(x, y);
            pixel[0] = mix(pixel[0], 255, blend);
            pixel[1] = mix(pixel[1], 96, blend);
            pixel[2] = mix(pixel[2], 72, blend);
        }
    }
}

fn mix(from: u8, to: u8, weight: f32) -> u8 {
    (from as f32 * (1.0 - weight) + to as f32 * weight).round() as u8
}

/// 0..1 → 色标上的一点。
fn colour(level: f32) -> [u8; 4] {
    let level = level.clamp(0.0, 1.0);
    for pair in STOPS.windows(2) {
        let (from_at, from) = pair[0];
        let (to_at, to) = pair[1];
        if level <= to_at {
            let weight = (level - from_at) / (to_at - from_at).max(1e-6);
            return [
                mix(from[0], to[0], weight),
                mix(from[1], to[1], weight),
                mix(from[2], to[2], weight),
                255,
            ];
        }
    }
    [255, 255, 255, 255]
}

fn to_render_image(raster: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([Frame::new(raster)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ngy_audio_engine::spectral::{Grid, SpectralConfig};

    #[test]
    fn colour_band_is_monotonic_in_brightness() {
        let mut last = 0u32;
        for step in 0..=10 {
            let pixel = colour(step as f32 / 10.0);
            let brightness = pixel[0] as u32 + pixel[1] as u32 + pixel[2] as u32;
            assert!(brightness >= last, "色标在第 {step} 档变暗了");
            last = brightness;
        }
    }

    #[test]
    fn pooling_picks_the_loudest_frame_in_a_column() {
        // 构造一张 3 帧的图，中间那帧有一根亮线；缩小到一列时它必须留下来。
        let grid = Grid::new(48_000, SpectralConfig::COARSE, 3);
        let bins = grid.bins();
        let mut level = vec![0u8; 3 * bins];
        level[bins + 5] = 255;
        let spectrogram = Spectrogram::from_levels(grid, 3.0, level);

        let view = View {
            start: 0.0,
            span: grid.duration(),
            width: 1.0,
            height: 100.0,
            min_hz: 24.0,
            max_hz: grid.nyquist(),
        };
        let columns = pool_columns(&spectrogram, &view, 1, bins);
        assert_eq!(columns[5], 255, "瞬态被平均掉了");
    }
}
