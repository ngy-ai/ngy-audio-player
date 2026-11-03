//! 频谱修复：整曲频谱图、笔刷蒙版、频域插值重建与编辑层。
//!
//! 和 [`crate::waveform`] 一样，这里只产出数据，不依赖界面：界面拿到
//! [`Spectrogram`] 自己上色，拿到 [`Mask`] 自己涂，最后交给 [`repair::render`]
//! 换出一段新 PCM，装进 [`EditSet`] 按帧号贴回原曲。
//!
//! 三个概念必须分清：
//!
//! * [`Grid`] —— 时间 / 频率坐标。分析和重建必须落在同一张网格上，否则「第
//!   300 帧」在三处各指一个东西。
//! * [`Mask`] —— 用户涂出来的 0..1 覆盖度，和网格同形；它只说「哪里要处理」，
//!   不说「怎么处理」。
//! * [`SpectralEdit`] —— 重建结果：一段立体声 PCM 加它的起始帧号。
//!
//! 整条链路是非破坏性的：源文件只读，编辑留在内存里，播放和导出时按帧贴回去。

mod edit;
mod grid;
mod inpaint;
mod mask;
mod repair;
mod spectrogram;
mod stft;

pub use edit::{EditSet, SpectralEdit};
pub use grid::{Grid, SpectralConfig};
pub use mask::{Brush, Mask, MaskBounds, PaintMode};
pub use repair::{RepairMode, RepairOptions, decode_frames, render};
pub use spectrogram::{Spectrogram, analyze};
