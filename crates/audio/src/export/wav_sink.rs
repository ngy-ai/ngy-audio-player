//! 流式写立体声 WAV：先写占位头，边算边写，收尾回填长度。
//!
//! 只管写盘，不关心「导出什么、怎么处理样本」：离线渲染也直接用它。

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;

use anyhow::Context;

use crate::convert::write_header;

use super::BitDepth;

/// 流式写立体声 WAV：先写占位头，边算边写，`finish` 时回填长度。
///
/// 给离线渲染用——整首工程先在内存里攒成 `Vec<f32>` 再写，长工程会白吃几百 MB。
pub struct WavSink {
    path: PathBuf,
    writer: BufWriter<File>,
    rate: u32,
    depth: BitDepth,
    frames: u64,
    /// 抖动噪声源。`None` 表示这一路不加抖动（24 bit 默认如此）。
    noise: Option<Xorshift32>,
}

/// 固定种子的 xorshift32：同一份工程导出两次必须逐字节相同，
/// 所以不能用系统随机数。
struct Xorshift32(u32);

impl Xorshift32 {
    fn new() -> Self {
        Self(0x9E37_79B9)
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// 均匀分布在 `[0, 1)`。
    fn uniform(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / 16_777_216.0
    }
}

/// 一个量化步长对应多少「1.0 满刻度」。
fn lsb(depth: BitDepth) -> f32 {
    match depth {
        BitDepth::Bits16 => 1.0 / 32_768.0,
        BitDepth::Bits24 => 1.0 / 8_388_608.0,
    }
}

impl WavSink {
    pub fn create(path: impl Into<PathBuf>, rate: u32, depth: BitDepth) -> anyhow::Result<Self> {
        let path = path.into();
        let file =
            File::create(&path).with_context(|| format!("创建文件失败：{}", path.display()))?;
        let mut writer = BufWriter::new(file);
        let rate = rate.max(1);
        write_header(&mut writer, rate, 0, depth.bits()).context("写入 WAV 头失败")?;
        Ok(Self {
            path,
            writer,
            rate,
            // 16 bit 的量化底噪听得出来，默认就加抖动；24 bit 底噪本来就低，默认不加。
            noise: (depth == BitDepth::Bits16).then(Xorshift32::new),
            depth,
            frames: 0,
        })
    }

    /// 显式指定要不要抖动。24 bit 想开就开，16 bit 想关也能关。
    pub fn with_dither(mut self, on: bool) -> Self {
        self.noise = on.then(Xorshift32::new);
        self
    }

    /// 追加一段交错 `f32` 样本，长度不限，按帧对齐。
    pub fn write(&mut self, samples: &[f32]) -> anyhow::Result<()> {
        let depth = self.depth;
        let step = lsb(depth);
        let mut bytes = Vec::with_capacity(samples.len() * usize::from(depth.bits()) / 8);
        for sample in samples {
            // TPDF：两个均匀随机数相减，幅度在 ±1 个量化步长内。
            // 只在最终量化前加这一次——中间处理链上加会越叠越大。
            //
            // 数字静音保持为 0：给「本来就没有信号」的样本加抖动，只会把全零的
            // 静音轨变成 ±1 LSB 的噪声，也破坏「静音导出全零」这条约定。
            let value = match self.noise.as_mut() {
                Some(noise) if *sample != 0.0 => {
                    *sample + (noise.uniform() - noise.uniform()) * step
                }
                _ => *sample,
            };
            push_sample(&mut bytes, value, depth);
        }
        self.writer.write_all(&bytes).context("写入 WAV 数据失败")?;
        self.frames += (samples.len() / 2) as u64;
        if self.frames * depth.frame_bytes() > u32::MAX as u64 {
            anyhow::bail!("结果超过 4 GB，超出 WAV 能表示的长度");
        }
        Ok(())
    }

    /// 回填长度并落盘。
    pub fn finish(mut self) -> anyhow::Result<()> {
        self.writer.flush().context("写入 WAV 数据失败")?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|error| error.into_error())?;
        file.seek(SeekFrom::Start(0)).context("回填 WAV 头失败")?;
        let data_len = (self.frames * self.depth.frame_bytes()) as u32;
        write_header(&mut file, self.rate, data_len, self.depth.bits())
            .context("回填 WAV 头失败")?;
        file.flush().context("写入 WAV 数据失败")?;
        Ok(())
    }

    /// 放弃这次导出：关掉文件并删掉半截结果。
    pub fn abort(self) {
        let path = self.path;
        drop(self.writer);
        let _ = std::fs::remove_file(path);
    }
}

/// 压成小端 i16。`export_wav` 的逐块写出也用它，所以对兄弟模块可见。
pub(super) fn quantize(sample: f32) -> [u8; 2] {
    let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
    value.to_le_bytes()
}

/// 按位深把一个样本压成小端字节。
fn push_sample(bytes: &mut Vec<u8>, sample: f32, depth: BitDepth) {
    match depth {
        BitDepth::Bits16 => bytes.extend_from_slice(&quantize(sample)),
        BitDepth::Bits24 => {
            let value = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            // 24 bit 就是 i32 的低三个字节，小端顺序下直接取前三个。
            bytes.extend_from_slice(&value.to_le_bytes()[..3]);
        }
    }
}
