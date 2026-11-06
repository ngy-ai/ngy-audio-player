//! 离线渲染：把整份工程（或其中一段）混成一个音频文件。
//!
//! 踩的是实时播放同一套 `Mixer`，区别只在时钟——这里自己按块推进，
//! 不必等设备回调，所以能比实时快得多。
//!
//! 边算边写，不先攒成 `Vec<f32>`：40 分钟的 48 kHz 立体声工程攒下来就是
//! 900 MB，长工程会平白吃掉半个内存。WAV 走 `WavSink`（先占位再回填长度），
//! 压缩格式走 `Encoder`，把 PCM 直接从管道灌给 ffmpeg，不落中间文件。
//!
//! 按职责拆开：`options` 放选项与区间，`measure` 放归一化测量，
//! `writer` 放分块混音与写盘，`engine` 放对外的渲染入口。

mod engine;
mod measure;
mod options;
mod writer;

pub use engine::{render, render_samples, render_wav};
pub use options::{Dither, Normalize, RenderOptions};

pub(in crate::engine) use engine::render_with_gain;
pub(in crate::engine) use measure::measure_gain;
pub(in crate::engine) use options::{Take, ensure_encoder, resolve_range};
pub(in crate::engine) use writer::render_into;

#[cfg(test)]
mod tests;
