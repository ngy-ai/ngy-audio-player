//! 内置 WAV 编码：解码 → 16 bit PCM → 自己写 RIFF 头。
//!
//! 没装 ffmpeg 时这是唯一还能用的目标格式。采样率保持源文件不变（Symphonia 直接给出
//! 原始采样率），只把样本量化成 16 bit —— 这也是所有「导出 WAV」工具的默认行为。

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, bail};

use super::{Progress, Source};
use crate::decode;

const CHANNELS: u16 = 2;
const BITS: u16 = 16;
/// 一帧 = 左右两个 16 bit 样本。
const FRAME_BYTES: u64 = (CHANNELS as u64) * (BITS as u64) / 8;
const HEADER_LEN: u32 = 44;

pub(super) fn encode(
    source: &Source,
    output: &std::path::Path,
    cancel: &AtomicBool,
    progress: Progress<'_>,
) -> anyhow::Result<()> {
    let mut decoder = decode::open_range(&source.path, 48_000, source.window)?;
    let spec = decoder.spec();
    let rate = spec.rate.max(1);
    let total_frames = source
        .duration
        .map(|duration| (duration.as_secs_f64() * rate as f64).round() as u64)
        .filter(|frames| *frames > 0);

    let file =
        File::create(output).with_context(|| format!("创建文件失败：{}", output.display()))?;
    let mut writer = BufWriter::new(file);
    // 先写一个长度待定的头，流完了再回填：解码前不知道总帧数。
    write_header(&mut writer, rate, 0, BITS).context("写入 WAV 头失败")?;

    let mut frames: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        let Some(chunk) = decoder.next_chunk()? else {
            break;
        };

        let mut buffer = Vec::with_capacity(chunk.len() * 2);
        for sample in chunk {
            let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            buffer.extend_from_slice(&value.to_le_bytes());
        }
        writer.write_all(&buffer).context("写入 WAV 数据失败")?;

        frames += buffer.len() as u64 / FRAME_BYTES;
        if frames * FRAME_BYTES > u32::MAX as u64 {
            bail!("结果超过 4 GB，WAV 装不下；改用 FLAC 或 MP3");
        }
        progress(total_frames.map(|total| (frames as f32 / total as f32).clamp(0.0, 1.0)));
    }

    writer.flush().context("写入 WAV 数据失败")?;
    let mut file = writer.into_inner().map_err(|error| error.into_error())?;
    file.seek(SeekFrom::Start(0)).context("回填 WAV 头失败")?;
    write_header(&mut file, rate, (frames * FRAME_BYTES) as u32, BITS)
        .context("回填 WAV 头失败")?;
    file.flush().context("写入 WAV 数据失败")?;
    progress(Some(1.0));
    Ok(())
}

/// 标准 44 字节 PCM 头。`data_len` 为 0 时是占位，由调用方最后回填。
///
/// 导出模块（`crate::export`）也用这个头：两处写的 WAV 必须完全一致。
pub(crate) fn write_header(
    writer: &mut impl Write,
    rate: u32,
    data_len: u32,
    bits: u16,
) -> std::io::Result<()> {
    let block_align = CHANNELS * bits.div_ceil(8);
    let byte_rate = rate * u32::from(block_align);

    writer.write_all(b"RIFF")?;
    writer.write_all(&(HEADER_LEN - 8 + data_len).to_le_bytes())?;
    writer.write_all(b"WAVE")?;
    writer.write_all(b"fmt ")?;
    writer.write_all(&16u32.to_le_bytes())?;
    writer.write_all(&1u16.to_le_bytes())?; // PCM
    writer.write_all(&CHANNELS.to_le_bytes())?;
    writer.write_all(&rate.to_le_bytes())?;
    writer.write_all(&byte_rate.to_le_bytes())?;
    writer.write_all(&block_align.to_le_bytes())?;
    writer.write_all(&bits.to_le_bytes())?;
    writer.write_all(b"data")?;
    writer.write_all(&data_len.to_le_bytes())?;
    Ok(())
}
