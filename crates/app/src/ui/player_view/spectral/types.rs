//! 面板里共用的小类型与常量：工具、一步操作、笔刷设置、画布坐标。
//!
//! 都只有数据没有布局：`panel` 持有它们，`input` 填它们，`raster` / `render` 读它们。

use gpui_kit::component::slider::SliderState;
use gpui_kit::*;

use ngy_audio_engine::spectral::{Brush, Grid, PaintMode, SpectralEdit};

/// 视图默认铺多长一段。整曲铺满时一帧只有一个像素宽，涂不出东西来。
pub(in crate::ui::player_view) const DEFAULT_SPAN: f64 = 12.0;
/// 放大 / 缩小的最短窗口。
pub(in crate::ui::player_view) const MIN_SPAN: f64 = 0.02;
/// 画笔最少要覆盖多少帧：画得再细也得有东西可改。
pub(super) const MIN_RADIUS_FRAMES: f32 = 0.5;

/// 会话里最多替几首曲目记住修复结果。
///
/// 一段修复是几秒到几十秒的立体声 f32，几 MB 起步；缓存整个曲库会吃光内存，
/// 但只留当前这一首又会在「关面板听一下再回来」时丢掉全部工作。
pub(super) const SPECTRAL_CACHE: usize = 4;

/// 撤销栈里最多留几步「应用修复」。再多就该考虑只留最近的了。
pub(super) const MAX_APPLIED_STEPS: usize = 20;

/// 一次涂抹：从按下到松开之间经过的点。
pub(in crate::ui::player_view) struct Stroke {
    pub(super) points: Vec<(f32, f32)>,
    pub(super) brush: Brush,
    pub(super) mode: PaintMode,
}

/// 画布上按一下是「刷」、「拉框」还是「打谐波梳」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui::player_view) enum Tool {
    #[default]
    Brush,
    Rect,
    Harmonic,
}

impl Tool {
    pub const ALL: [Self; 3] = [Self::Brush, Self::Rect, Self::Harmonic];

    pub fn label(self) -> &'static str {
        match self {
            Self::Brush => "笔刷",
            Self::Rect => "框选",
            Self::Harmonic => "谐波",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Brush => "按住拖动画一笔，羽化按笔刷半径算",
            Self::Rect => "按住拖出一个矩形，松手一次涂满整块",
            Self::Harmonic => "点一下定基频，整簇谐波一起涂掉（去嗡嗡声、去乐器）",
        }
    }
}

/// 正在拖的框，坐标是画布局部像素。
#[derive(Clone, Copy, Debug)]
pub(in crate::ui::player_view) struct RectDrag {
    pub from: (f32, f32),
    pub to: (f32, f32),
}

/// 可以撤销的一步。
///
/// 涂鸦类是「重放」出来的：存点比存整张蒙版省得多，重放几十笔的时间远小于一次
/// 重绘。`Applied` 存的是重建结果本身，所以重做时不用再跑一遍 FFT —— 撤销时把
/// 样本留在重做栈里，就是这个用意的。
pub(in crate::ui::player_view) enum Step {
    Stroke(Stroke),
    Rect {
        from: (f32, f32),
        to: (f32, f32),
        brush: Brush,
        mode: PaintMode,
    },
    /// 谐波梳：同一组频点在若干帧上各盖一个印子。
    Harmonics {
        frames: Vec<f32>,
        bins: Vec<f32>,
        brush: Brush,
        mode: PaintMode,
    },
    /// 一次「应用修复」。重放时把蒙版收掉 —— 修完还留着涂鸦会让人以为没处理。
    Applied(SpectralEdit),
    Clear,
}

/// 界面上的笔刷设置。半径按**像素**给：用户看到的圈是屏幕上的圈，
/// 换时间尺度时笔刷覆盖的音乐长度自然会跟着变。
pub(super) struct BrushSettings {
    pub size: Entity<SliderState>,
    pub feather: Entity<SliderState>,
    pub strength: Entity<SliderState>,
}

/// 频谱画布的坐标：横向是时间，纵向是对数频率。
#[derive(Clone, Copy, Debug)]
pub(in crate::ui::player_view) struct View {
    pub start: f64,
    pub span: f64,
    pub width: f32,
    pub height: f32,
    pub min_hz: f32,
    pub max_hz: f32,
}

impl View {
    pub(super) fn time_at(&self, x: f32) -> f64 {
        self.start + (x / self.width).clamp(-0.5, 1.5) as f64 * self.span
    }

    pub(super) fn x_of(&self, seconds: f64) -> f32 {
        ((seconds - self.start) / self.span) as f32 * self.width
    }

    pub(super) fn hz_at(&self, y: f32) -> f32 {
        let ratio = 1.0 - (y / self.height).clamp(0.0, 1.0);
        self.min_hz * (self.max_hz / self.min_hz).powf(ratio)
    }

    pub(super) fn y_of(&self, hz: f32) -> f32 {
        let ratio = (hz.max(self.min_hz) / self.min_hz).ln() / (self.max_hz / self.min_hz).ln();
        (1.0 - ratio) * self.height
    }

    pub(super) fn frame_at_x(&self, x: f32, grid: &Grid) -> f32 {
        grid.frame_at(self.time_at(x))
    }

    pub(super) fn bin_at(&self, y: f32, grid: &Grid) -> f32 {
        grid.bin_at(self.hz_at(y))
    }
}
