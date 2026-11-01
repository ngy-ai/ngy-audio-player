//! 格式转换：把一条曲目（含 CUE 分轨）转成另一种格式。
//!
//! 两条路径：
//!
//! * [`TargetFormat::Wav`] 走内置编码器：Symphonia / ffmpeg 解码 → 自己写 PCM 头，
//!   采样率保持源文件不变，没装 ffmpeg 也能用；
//! * 其余格式走系统 ffmpeg 子进程：编码器、码率、容器都由它决定。
//!
//! ffmpeg 在这里仍是可选依赖：没装时 [`TargetFormat::available`] 为假，界面把对应
//! 选项置灰，WAV 照常可用。

mod ffmpeg;
mod wav;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::meta::TimeWindow;

/// 转换目标格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetFormat {
    Wav,
    Flac,
    Mp3,
    M4a,
    Ogg,
}

impl TargetFormat {
    /// 按「无损 → 有损」排：界面上的顺序就是这个。
    pub const ALL: [Self; 5] = [Self::Wav, Self::Flac, Self::Mp3, Self::M4a, Self::Ogg];

    pub fn label(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
            Self::M4a => "M4A",
            Self::Ogg => "OGG",
        }
    }

    /// 参数说明，界面上跟在格式名后面。
    pub fn note(self) -> &'static str {
        match self {
            Self::Wav => "无损 · 16 bit PCM",
            Self::Flac => "无损压缩",
            Self::Mp3 => "320 kbps",
            Self::M4a => "AAC 256 kbps",
            Self::Ogg => "Vorbis 质量 6",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Ogg => "ogg",
        }
    }

    /// 只有 WAV 有内置编码器，其余都要 ffmpeg 子进程。
    pub fn needs_ffmpeg(self) -> bool {
        !matches!(self, Self::Wav)
    }

    /// 当前这台机器能不能转成这个格式。
    pub fn available(self) -> bool {
        !self.needs_ffmpeg() || crate::has_ffmpeg()
    }
}

/// 一个待转换的曲目。
#[derive(Clone, Debug)]
pub struct Source {
    pub path: PathBuf,
    /// 分轨在整轨里的时间窗；整轨为 `None`。
    pub window: Option<TimeWindow>,
    /// 输出文件名用的名字（不含扩展名）。空则退回源文件名。
    pub name: String,
    /// 知道时长就能报百分比；不知道也不影响转换，只是进度条变成「在跑」。
    pub duration: Option<Duration>,
}

impl Source {
    pub fn new(
        path: impl Into<PathBuf>,
        window: Option<TimeWindow>,
        name: impl Into<String>,
        duration: Option<Duration>,
    ) -> Self {
        Self {
            path: path.into(),
            window,
            name: name.into(),
            duration,
        }
    }

    /// 界面上显示的名字。
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
        file_stem(&self.path)
    }
}

/// 进度回调：`Some(0.0..=1.0)` 是确定的百分比，`None` 表示总长未知、只能显示在跑。
pub type Progress<'a> = &'a mut dyn FnMut(Option<f32>);

/// 转换目标的完整路径。
///
/// 同名文件已经存在时自动加 ` (1)`、` (2)`：转换永远不覆盖用户已有的文件，
/// 重复转同一个文件也不会把上一次的结果冲掉。
pub fn output_path(dir: &Path, source: &Source, target: TargetFormat) -> PathBuf {
    let stem = output_stem(source);
    let ext = target.extension();
    let mut candidate = dir.join(format!("{stem}.{ext}"));
    let mut index = 1usize;
    while candidate.exists() {
        candidate = dir.join(format!("{stem} ({index}).{ext}"));
        index += 1;
    }
    candidate
}

/// 转一个文件。失败或取消时删掉半成品，目录里不留坏文件。
pub fn convert(
    source: &Source,
    target: TargetFormat,
    output: &Path,
    cancel: &AtomicBool,
    progress: Progress<'_>,
) -> anyhow::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("已取消");
    }

    let result = match target {
        TargetFormat::Wav => wav::encode(source, output, cancel, progress),
        _ => ffmpeg::encode(source, target, output, cancel, progress),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(output);
    }
    result.with_context(|| format!("转换失败：{}", source.path.display()))
}

/// 输出文件名：优先用标题（CUE 分轨靠它区分），否则退回文件名。
fn output_stem(source: &Source) -> String {
    let stem = file_stem(&source.path);
    let raw = if !source.name.trim().is_empty() {
        source.name.trim().to_string()
    } else if let Some(window) = source.window {
        // 没有标题的分轨只能靠起点时间区分，否则整张碟会变成一串 (1)(2)(3)。
        format!("{stem} - {}", clock(window.start))
    } else {
        stem
    };
    sanitize(&raw)
}

/// 去掉文件名里的非法字符，并挡掉 Windows 不允许的结尾点 / 空格。
fn sanitize(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|character| match character {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            character if character.is_control() => '_',
            character => character,
        })
        .take(120)
        .collect();
    while out.ends_with([' ', '.']) {
        out.pop();
    }
    if out.is_empty() {
        "audio".to_string()
    } else {
        out
    }
}

/// `m-ss`：给分轨命名用的短时间。用 `-` 而不是 `:` —— 冒号在 Windows 文件名里非法。
fn clock(time: Duration) -> String {
    let total = time.as_secs();
    format!("{}-{:02}", total / 60, total % 60)
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| "audio".to_string())
}
