//! 面板状态与生命周期：字段、构造、视口换算、蒙版重放。
//!
//! 分析 / 重建 / 试听 / 导出这些动作在 `actions` 里，绘制在 `render` 与 `raster` 里。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use ::image::RgbaImage;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::spectral::{
    Brush, EditSet, Grid, Mask, PaintMode, RepairMode, SpectralConfig, Spectrogram,
};

use super::super::view::PlayerView;
use super::slider::value_of;
use super::types::{
    BrushSettings, DEFAULT_SPAN, MAX_APPLIED_STEPS, MIN_RADIUS_FRAMES, MIN_SPAN, RectDrag, Step,
    Tool, View,
};

pub(in crate::ui::player_view) struct SpectralPanel {
    pub(super) view: WeakEntity<PlayerView>,
    pub(super) track: Arc<TrackMeta>,
    pub(super) config: SpectralConfig,

    pub(super) spectrogram: Option<Spectrogram>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) progress: Arc<AtomicU32>,
    pub(super) shown_progress: u32,
    pub(super) cancel: Arc<AtomicBool>,

    pub(super) mask: Mask,
    /// 撤销栈。涂鸦和「应用修复」共用一个栈，撤销按发生的先后走。
    pub(super) history: Vec<Step>,
    pub(super) redo: Vec<Step>,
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
            redo: Vec::new(),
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
        self.redo.clear();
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
                Step::Stroke(stroke) => {
                    for pair in stroke.points.windows(2) {
                        self.mask
                            .stroke(pair[0], pair[1], stroke.brush, stroke.mode);
                    }
                    if let Some(point) = stroke.points.first().copied() {
                        self.mask.stamp(point.0, point.1, stroke.brush, stroke.mode);
                    }
                }
                Step::Rect {
                    from,
                    to,
                    brush,
                    mode,
                } => self.mask.rect(*from, *to, *brush, *mode),
                Step::Harmonics {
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
                Step::Applied(_) => self.mask.clear(),
                Step::Clear => self.mask.clear(),
            }
        }
        self.mask_version += 1;
    }

    /// 记一步新操作。重做栈在这一点上作废 —— 分叉之后旧的「下一步」已经不成立。
    pub(super) fn push_step(&mut self, step: Step) {
        self.history.push(step);
        self.redo.clear();
        // 每一步「应用修复」都带着几 MB 的重建样本：栈再深也不能无限留着，
        // 扔掉最早的几步（涂鸦步很小，不占什么）。
        let applied: Vec<usize> = self
            .history
            .iter()
            .enumerate()
            .filter(|(_, step)| matches!(step, Step::Applied(_)))
            .map(|(index, _)| index)
            .collect();
        if applied.len() > MAX_APPLIED_STEPS {
            self.history.remove(applied[0]);
        }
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
