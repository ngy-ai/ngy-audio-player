//! 导出选项与区间 / 编码器预检。

use anyhow::bail;

use ngy_audio_engine::export::{BitDepth, DEFAULT_BITRATE, ExportFormat};

use crate::engine::StemOptions;
use crate::project::Project;
use crate::time::Frames;

/// 导出时的归一化方式。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Normalize {
    #[default]
    Off,
    /// 把峰值抬到 `target_db` dBFS。适合素材本身动态不大、只要不削顶的场合。
    Peak { target_db: f32 },
    /// 把积分响度抬到 `target_lufs` LUFS（EBU R128）。跨曲目音量一致靠它。
    Loudness { target_lufs: f32 },
}

/// 导出时的抖动策略。
///
/// 量化到整数采样时，低电平信号的误差会跟信号相关，听感上就是「量化台阶」；
/// 加一点三角分布噪声（TPDF）能把这种相关性打散成白噪。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dither {
    /// 16 bit 加、24 bit 不加：24 bit 的量化底噪本来就低到听不见。
    #[default]
    Auto,
    Off,
    Always,
}

impl Dither {
    pub fn enabled_for(self, depth: BitDepth) -> bool {
        match self {
            Self::Auto => depth == BitDepth::Bits16,
            Self::Off => false,
            Self::Always => true,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Always,
            Self::Always => Self::Off,
            Self::Off => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动（16 bit 开）",
            Self::Off => "关闭",
            Self::Always => "始终开",
        }
    }
}

/// 导出选项。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderOptions {
    pub format: ExportFormat,
    /// 要不要归一化、按哪种量归一化。开了要多混一遍测量，渲染时间翻倍。
    pub normalize: Normalize,
    /// WAV 的位深。压缩格式由编码器决定，这一项不起作用。
    pub depth: BitDepth,
    /// 量化抖动的时机。压缩格式由编码器自己处理，这一项只影响 WAV。
    pub dither: Dither,
    /// 编码码率（kbps）。只对按码率编码的格式生效。
    pub bitrate_kbps: u16,
    /// 输出采样率。`None` 表示沿用工程采样率；CD 预设会填 44.1 kHz。
    pub output_rate: Option<u32>,
    /// 真峰上限（dBTP），`None` 表示不限制。响度归一化撞到削顶时用它把增益压回来。
    pub true_peak_ceiling_db: Option<f32>,
    /// 分轨导出。`Some` 时由 [`render_stems`](super::render_stems) 按每一轨各写一个文件，
    /// [`render`] 自己忽略这一项。
    pub stems: Option<StemOptions>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Wav,
            normalize: Normalize::Off,
            depth: BitDepth::Bits16,
            dither: Dither::Auto,
            bitrate_kbps: DEFAULT_BITRATE,
            output_rate: None,
            true_peak_ceiling_db: None,
            stems: None,
        }
    }
}

/// 把 `range` 夹到工程范围内，返回 `(起点, 长度)`。
pub(in crate::engine) fn resolve_range(
    project: &Project,
    range: Option<(Frames, Frames)>,
) -> (Frames, Frames) {
    match range {
        Some((start, end)) => {
            let end = end.min(project.length());
            (start.min(end), end.saturating_sub(start))
        }
        None => (0, project.length()),
    }
}

pub(in crate::engine) fn ensure_encoder(format: ExportFormat) -> anyhow::Result<()> {
    if format.available() {
        return Ok(());
    }
    let encoder = format.encoder().unwrap_or("编码器");
    bail!(
        "导出 {} 需要 ffmpeg 带 {encoder} 编码器；没装 ffmpeg 时只能用 WAV",
        format.label()
    );
}

/// 一次渲染要混的那一段：从哪一帧起、混多长、整段乘多少增益。
///
/// 三个值总是一起出现，凑成结构既少传参数，也不会出现「把长度当增益传」这种糊。
#[derive(Clone, Copy)]
pub(in crate::engine) struct Take {
    pub(in crate::engine) start: Frames,
    pub(in crate::engine) total: Frames,
    pub(in crate::engine) gain: f32,
}
