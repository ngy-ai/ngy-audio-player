//! 频谱修复：频谱图、笔刷蒙版与频域重建。
//!
//! 与「正在播放」那排装饰性的频谱柱无关 —— 这一块是编辑器：一条曲目摊成
//! 帧 × 频率的二维图，涂哪块就修哪块。
//!
//! 拆成四块：
//!
//! * 本文件：状态、生命周期、时间窗与坐标换算；
//! * [`raster`]：把频谱和蒙版画成一张位图（GPUI 只吃整张图，这里自己上色）；
//! * [`input`]：鼠标 → 帧 / bin 的笔刷；
//! * [`actions`]：分析、重建、试听、导出；
//! * [`render`]：布局与控件。

mod actions;
mod input;
mod raster;
mod render;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use ::image::RgbaImage;
use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::*;

use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::spectral::{
    Brush, EditSet, Grid, Mask, PaintMode, RepairMode, SpectralConfig, Spectrogram,
};

use super::view::PlayerView;

/// 视图默认铺多长一段。整曲铺满时一帧只有一个像素宽，涂不出东西来。
const DEFAULT_SPAN: f64 = 12.0;
/// 放大 / 缩小的最短窗口。
const MIN_SPAN: f64 = 0.02;
/// 画笔最少要覆盖多少帧：画得再细也得有东西可改。
const MIN_RADIUS_FRAMES: f32 = 0.5;

/// 一次涂抹：从按下到松开之间经过的点。
pub(super) struct Stroke {
    points: Vec<(f32, f32)>,
    brush: Brush,
    mode: PaintMode,
}

/// 画布上按一下是「刷」、「拉框」还是「打谐波梳」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tool {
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
pub(super) struct RectDrag {
    pub from: (f32, f32),
    pub to: (f32, f32),
}

/// 可以撤销的一步。笔刷是「重放」出来的：存点比存整张蒙版省得多，
/// 而重放几十笔的时间远小于一次重绘。
pub(super) enum MaskStep {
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
    Clear,
}

/// 界面上的笔刷设置。半径按**像素**给：用户看到的圈是屏幕上的圈，
/// 换时间尺度时笔刷覆盖的音乐长度自然会跟着变。
pub(super) struct BrushSettings {
    pub size: Entity<SliderState>,
    pub feather: Entity<SliderState>,
    pub strength: Entity<SliderState>,
}

pub(super) struct SpectralPanel {
    view: WeakEntity<PlayerView>,
    pub(super) track: Arc<TrackMeta>,
    pub(super) config: SpectralConfig,

    pub(super) spectrogram: Option<Spectrogram>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) progress: Arc<AtomicU32>,
    pub(super) shown_progress: u32,
    pub(super) cancel: Arc<AtomicBool>,

    pub(super) mask: Mask,
    pub(super) history: Vec<MaskStep>,
    pub(super) brush: BrushSettings,
    pub(super) paint: PaintMode,
    pub(super) tool: Tool,
    pub(super) rect_drag: Option<RectDrag>,
    pub(super) mode: RepairMode,
    pub(super) attenuation: Entity<SliderState>,

    /// 横向视图：起点（秒）与跨度（秒）。
    pub(super) view_start: f64,
    pub(super) view_span: f64,

    /// 画布在窗口里的位置，鼠标事件只给窗口坐标，得靠它换成局部坐标。
    pub(super) bounds: Rc<Cell<(f32, f32, f32, f32)>>,
    /// 上一次轮询看到的画布尺寸，用来判断布局有没有变。
    pub(super) drawn_size: (f32, f32),
    pub(super) painting: bool,
    pub(super) last: Option<(f32, f32)>,
    /// 指针下的位置（秒、Hz），状态栏拿去显示读数。
    pub(super) hover: Option<(f64, f32)>,

    pub(super) edits: EditSet,
    pub(super) working: bool,
    pub(super) preview: Option<std::path::PathBuf>,
    pub(super) notice: Option<(String, Instant)>,

    /// 位图缓存。频谱图那张贵（要按列池化），改蒙版时只重贴蒙版。
    pub(super) base: Option<RgbaImage>,
    pub(super) base_key: Option<(u32, u32, u64, u64)>,
    pub(super) image: Option<Arc<RenderImage>>,
    pub(super) image_key: Option<(u32, u32, u64, u64, u64)>,
    pub(super) mask_version: u64,
}

impl SpectralPanel {
    pub(super) fn new(
        view: WeakEntity<PlayerView>,
        track: Arc<TrackMeta>,
        cx: &mut Context<Self>,
    ) -> Self {
        let size = cx.new(|_| {
            SliderState::new()
                .min(4.0)
                .max(80.0)
                .step(1.0)
                .default_value(24.0)
        });
        let feather = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.05)
                .default_value(0.45)
        });
        let strength = cx.new(|_| {
            SliderState::new()
                .min(0.1)
                .max(1.0)
                .step(0.05)
                .default_value(1.0)
        });
        let attenuation = cx.new(|_| {
            SliderState::new()
                .min(-60.0)
                .max(-6.0)
                .step(1.0)
                .default_value(-24.0)
        });
        for slider in [&size, &feather, &strength, &attenuation] {
            cx.subscribe(slider, |_, _, _: &SliderEvent, cx| cx.notify())
                .detach();
        }

        let origin = track.window.map(|window| window.start).unwrap_or_default();
        let span = track
            .duration
            .map(|duration| duration.as_secs_f64())
            .filter(|seconds| *seconds > 0.0)
            .map(|seconds| seconds.min(DEFAULT_SPAN))
            .unwrap_or(DEFAULT_SPAN);

        Self {
            view,
            track,
            config: SpectralConfig::default(),
            spectrogram: None,
            loading: false,
            error: None,
            progress: Arc::new(AtomicU32::new(0)),
            shown_progress: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            mask: Mask::new(0, 1),
            history: Vec::new(),
            brush: BrushSettings {
                size,
                feather,
                strength,
            },
            paint: PaintMode::Paint,
            tool: Tool::Brush,
            rect_drag: None,
            mode: RepairMode::Reconstruct,
            attenuation,
            view_start: 0.0,
            view_span: span.max(MIN_SPAN),
            bounds: Rc::new(Cell::new((0.0, 0.0, 0.0, 0.0))),
            drawn_size: (0.0, 0.0),
            painting: false,
            last: None,
            hover: None,
            edits: EditSet::new(origin, 48_000),
            working: false,
            preview: None,
            notice: None,
            base: None,
            base_key: None,
            image: None,
            image_key: None,
            mask_version: 0,
        }
    }

    pub(super) fn grid(&self) -> Option<&Grid> {
        self.spectrogram
            .as_ref()
            .map(|spectrogram| &spectrogram.grid)
    }

    pub(super) fn duration(&self) -> f64 {
        self.spectrogram
            .as_ref()
            .map(|spectrogram| spectrogram.duration)
            .or_else(|| self.track.duration.map(|duration| duration.as_secs_f64()))
            .unwrap_or(0.0)
    }

    pub(super) fn view(&self) -> View {
        let (_, _, width, height) = self.bounds.get();
        View {
            start: self.view_start,
            span: self.view_span.max(MIN_SPAN),
            width: width.max(1.0),
            height: height.max(1.0),
            min_hz: 24.0,
            max_hz: self
                .grid()
                .map(|grid| grid.nyquist().min(20_000.0))
                .unwrap_or(20_000.0),
        }
    }

    /// 把视图夹回曲目范围，并保持跨度不变。
    pub(super) fn clamp_view(&mut self) {
        let duration = self.duration().max(MIN_SPAN);
        self.view_span = self.view_span.clamp(MIN_SPAN, duration);
        self.view_start = self
            .view_start
            .clamp(0.0, (duration - self.view_span).max(0.0));
    }

    /// 当前视口内、鼠标位置处的笔刷形状。
    pub(super) fn brush_at(&self, y: f32, cx: &App) -> Brush {
        let Some(grid) = self.grid() else {
            return Brush::default();
        };
        let view = self.view();
        let radius = value_of(&self.brush.size, cx);
        let frames_per_second = 1.0 / grid.hop_seconds();
        let radius_frames =
            (radius as f64 / view.width as f64 * view.span * frames_per_second) as f32;
        let radius_frames = radius_frames.max(MIN_RADIUS_FRAMES);

        // 频率轴是对数的：屏幕上一段距离对应的 bin 数随位置变化，按上下两端算。
        let high = view.bin_at(y - radius, grid);
        let low = view.bin_at(y + radius, grid);
        let radius_bins = ((high - low).abs() * 0.5).max(0.5);

        Brush {
            radius_frames,
            radius_bins,
            feather: value_of(&self.brush.feather, cx).clamp(0.0, 1.0),
            strength: value_of(&self.brush.strength, cx).clamp(0.0, 1.0),
        }
    }

    /// 装载一张频谱图：建蒙版、对齐视口、丢掉旧位图。
    ///
    /// 分析完成和测试都走这里，避免「面板怎么进入就绪状态」有两套写法。
    pub(super) fn adopt(&mut self, spectrogram: Spectrogram) {
        let duration = spectrogram.duration.max(MIN_SPAN);
        self.view_span = self.view_span.min(duration).max(MIN_SPAN);
        self.view_start = 0.0;
        self.mask = Mask::for_grid(&spectrogram.grid);
        self.history.clear();
        self.mask_version += 1;
        self.base = None;
        self.base_key = None;
        self.image = None;
        self.image_key = None;
        self.spectrogram = Some(spectrogram);
    }

    /// 重放历史得到蒙版。撤销和清空都走这一条。
    pub(super) fn rebuild_mask(&mut self) {
        if let Some(grid) = self.grid().copied() {
            let frames = grid.frames;
            let bins = grid.bins();
            if self.mask.frames() != frames || self.mask.bins() != bins {
                self.mask = Mask::new(frames, bins);
            } else {
                self.mask.clear();
            }
        }
        for step in &self.history {
            match step {
                MaskStep::Stroke(stroke) => {
                    for pair in stroke.points.windows(2) {
                        self.mask
                            .stroke(pair[0], pair[1], stroke.brush, stroke.mode);
                    }
                    if let Some(point) = stroke.points.first().copied() {
                        self.mask.stamp(point.0, point.1, stroke.brush, stroke.mode);
                    }
                }
                MaskStep::Rect {
                    from,
                    to,
                    brush,
                    mode,
                } => self.mask.rect(*from, *to, *brush, *mode),
                MaskStep::Harmonics {
                    frames,
                    bins,
                    brush,
                    mode,
                } => {
                    for frame in frames {
                        for bin in bins {
                            self.mask.stamp(*frame, *bin, *brush, *mode);
                        }
                    }
                }
                MaskStep::Clear => self.mask.clear(),
            }
        }
        self.mask_version += 1;
    }

    /// 切换工具时收掉半截的框，免得切回来还挂着一个幽灵矩形。
    pub(super) fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tool = tool;
        self.rect_drag = None;
        cx.notify();
    }
}

impl Drop for SpectralPanel {
    fn drop(&mut self) {
        // 界面关掉就别再烧 CPU 分析了。
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// 频谱画布的坐标：横向是时间，纵向是对数频率。
#[derive(Clone, Copy, Debug)]
pub(super) struct View {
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

/// 滑块的当前值。
pub(super) fn value_of(state: &Entity<SliderState>, cx: &App) -> f32 {
    match state.read(cx).value() {
        SliderValue::Single(value) => value,
        SliderValue::Range(start, _) => start,
    }
}

/// 面板里的一次性提示，几秒后自己消失。
pub(super) fn fresh_notice(text: impl Into<String>) -> (String, Instant) {
    (text.into(), Instant::now())
}

impl PlayerView {
    /// 打开频谱修复视图。没有正在播放的曲目时，用列表里选中的那首。
    pub(super) fn open_spectral(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let track = self.playing.clone().or_else(|| {
            self.current_index()
                .and_then(|index| self.active_tracks().get(index).cloned())
        });
        let Some(track) = track else {
            self.notice = Some((
                "先播放或选中一首曲目，再打开频谱修复".into(),
                Instant::now(),
            ));
            cx.notify();
            return;
        };

        // 试听副本换不回列表就丢掉，别带着它进编辑器。
        self.stop_preview(cx);
        // 从时间线切过来时要顺手关掉混音器的输出，这条路径统一交给 set_view_mode。
        self.set_view_mode(super::timeline::ViewMode::Spectral, window, cx);

        let view = cx.entity().downgrade();
        let panel = cx.new(|cx| SpectralPanel::new(view, track, cx));
        self.spectral = Some(panel.clone());

        // 分析整条曲目要解码 + 做几万次 FFT，只能放后台。
        panel.update(cx, |panel, cx| panel.start_analysis(cx));
        cx.notify();
    }

    /// 关掉频谱视图，回到播放列表。
    pub(super) fn close_spectral(&mut self, cx: &mut Context<Self>) {
        self.stop_preview(cx);
        self.spectral = None;
        self.mode = super::timeline::ViewMode::Player;
        cx.notify();
    }

    /// 频谱视图的定时轮询：分析进度变了才重绘。
    pub(super) fn poll_spectral(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.spectral.clone() else {
            return;
        };
        panel.update(cx, |panel, cx| panel.poll(cx));
    }
}

impl SpectralPanel {
    /// 面板的定时轮询。只看两件事：分析进度、画布尺寸 —— 两者都得等布局或后台
    /// 线程产生变化，而它们没法直接 `notify` 到实体上。
    fn poll(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        if self.loading {
            let progress = self.progress.load(Ordering::Relaxed);
            if progress != self.shown_progress {
                self.shown_progress = progress;
                dirty = true;
            }
        }
        let (_, _, width, height) = self.bounds.get();
        if (width, height) != self.drawn_size {
            self.drawn_size = (width, height);
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
    }
}

/// 面板里的一次性提示：几秒后自己消失，错误一直留着直到有结果。
pub(super) fn notice_text(panel: &SpectralPanel) -> Option<String> {
    panel
        .notice
        .as_ref()
        .filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(6))
        .map(|(text, _)| text.clone())
        .or_else(|| panel.error.clone())
}
