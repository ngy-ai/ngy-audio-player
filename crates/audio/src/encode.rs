//! 把混好的样本直接交给 ffmpeg 编码。
//!
//! 走 stdin 管道（`-f f32le -ac 2 -ar <rate> -i pipe:0`），不落中间 WAV：
//! 中间文件既费磁盘，又被 RIFF 的 32 位长度卡在 4 GB，长工程等于白跑一趟。
//!
//! 编码失败或中途放弃都要删掉输出文件：留一个打不开的成品，用户会以为导出成功了。

use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};

use anyhow::{Context, bail};

use crate::decode::ffmpeg;
use crate::export::ExportFormat;

/// 一次 ffmpeg 编码会话。
///
/// 用完必须 [`Encoder::finish`] 或 [`Encoder::abort`]：只 drop 的话子进程会挂在
/// 管道上等输入，输出文件也不会被清理。
pub struct Encoder {
    child: Child,
    /// `None` 表示 stdin 已经关掉（`finish` / `abort` 之后）。
    stdin: Option<BufWriter<ChildStdin>>,
    output: PathBuf,
    format: ExportFormat,
}

impl Encoder {
    /// 起一个 ffmpeg 进程，准备接收 `rate` 采样率的 2 声道交错 `f32`。
    ///
    /// `bitrate_kbps` 只对 AAC / Opus 生效，其余格式按各自的参数编码。
    pub fn create(
        format: ExportFormat,
        rate: u32,
        bitrate_kbps: u16,
        output: impl Into<PathBuf>,
    ) -> anyhow::Result<Self> {
        if format == ExportFormat::Wav {
            bail!("WAV 由本程序直接写，不需要经过 ffmpeg");
        }
        if !format.available() {
            let encoder = format.encoder().unwrap_or("编码器");
            bail!(
                "导出 {} 需要 ffmpeg 带 {encoder} 编码器；没装 ffmpeg 时只能用 WAV",
                format.label()
            );
        }
        let exe = ffmpeg::ffmpeg_path().context("未找到系统 ffmpeg")?;
        let output = output.into();
        let rate = rate.max(1).to_string();

        let mut child = ffmpeg::command(exe)
            .args(["-y", "-nostdin", "-hide_banner", "-loglevel", "error"])
            // 输入是原始 PCM：采样率、声道数只能由我们声明，ffmpeg 无从推断。
            .args(["-f", "f32le", "-ar", rate.as_str(), "-ac", "2"])
            .arg("-i")
            .arg("pipe:0")
            .args(format.codec_args(bitrate_kbps))
            .arg(&output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .with_context(|| format!("启动 ffmpeg 失败：{}", exe.display()))?;
        let stdin = child.stdin.take().context("ffmpeg 的标准输入没有打开")?;

        Ok(Self {
            child,
            stdin: Some(BufWriter::new(stdin)),
            output,
            format,
        })
    }

    /// 追加一段交错 `f32` 样本。分块写，不必一次给完整首。
    pub fn write(&mut self, samples: &[f32]) -> anyhow::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            bail!("ffmpeg 的输入已经关闭");
        };
        let mut bytes = Vec::with_capacity(samples.len() * 4);
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        stdin.write_all(&bytes).context("把音频写给 ffmpeg 失败")
    }

    /// 关掉输入、等 ffmpeg 收尾。失败时删掉输出文件。
    pub fn finish(mut self) -> anyhow::Result<()> {
        // 先关 stdin：ffmpeg 读到 EOF 才会写出文件尾。
        let flushed = match self.stdin.take() {
            Some(mut stdin) => stdin.flush(),
            None => Ok(()),
        };
        if let Err(error) = flushed {
            self.stop();
            return Err(error).context("把音频写给 ffmpeg 失败");
        }

        let status = match self.child.wait() {
            Ok(status) => status,
            Err(error) => {
                self.stop();
                return Err(error).context("等待 ffmpeg 结束失败");
            }
        };
        if !status.success() {
            self.stop();
            bail!(
                "ffmpeg 编码 {} 失败（退出码 {status}）",
                self.format.label()
            );
        }
        Ok(())
    }

    /// 放弃这次编码：杀掉 ffmpeg 并删掉半成品。
    pub fn abort(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::DEFAULT_BITRATE;

    fn tone(seconds: f32, rate: u32) -> Vec<f32> {
        let frames = (rate as f32 * seconds) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for index in 0..frames {
            let value = (index as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            samples.push(value);
            samples.push(value);
        }
        samples
    }

    fn temp_output(extension: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ngy-encode-{}-{extension}", std::process::id()))
    }

    #[test]
    fn encodes_a_stream_to_flac() {
        if !ExportFormat::Flac.available() {
            eprintln!("跳过：本机 ffmpeg 没有 flac 编码器");
            return;
        }
        let output = temp_output("stream.flac");
        let mut encoder =
            Encoder::create(ExportFormat::Flac, 48_000, DEFAULT_BITRATE, &output).unwrap();
        // 按混音块的粒度喂，和真实路径一样不整首缓冲。
        for block in tone(1.0, 48_000).chunks(512 * 2) {
            encoder.write(block).unwrap();
        }
        encoder.finish().unwrap();

        let bytes = std::fs::read(&output).unwrap();
        assert!(bytes.len() > 1_000, "导出的 FLAC 太小");
        assert_eq!(&bytes[..4], b"fLaC", "不是 FLAC 文件");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn abort_removes_the_partial_file() {
        if !ExportFormat::Flac.available() {
            eprintln!("跳过：本机 ffmpeg 没有 flac 编码器");
            return;
        }
        let output = temp_output("abort.flac");
        let mut encoder =
            Encoder::create(ExportFormat::Flac, 48_000, DEFAULT_BITRATE, &output).unwrap();
        encoder.write(&tone(0.1, 48_000)).unwrap();
        encoder.abort();
        assert!(!output.exists(), "放弃编码不该留下半截文件");
    }

    #[test]
    fn wav_does_not_go_through_the_encoder() {
        let Err(error) = Encoder::create(
            ExportFormat::Wav,
            48_000,
            DEFAULT_BITRATE,
            temp_output("raw.wav"),
        ) else {
            panic!("WAV 不该走编码器");
        };
        assert!(
            format!("{error:#}").contains("直接写"),
            "错误信息：{error:#}"
        );
    }

    /// 每个压缩格式都要能被本程序自己解回来：导出完打不开等于没导出。
    #[test]
    fn every_ffmpeg_format_can_be_decoded_back() {
        for target in [
            ExportFormat::Flac,
            ExportFormat::Mp3,
            ExportFormat::Ogg,
            ExportFormat::Aac,
            ExportFormat::Opus,
        ] {
            if !target.available() {
                eprintln!("跳过 {}：本机 ffmpeg 没有对应编码器", target.label());
                continue;
            }
            let output = temp_output(&format!("back.{}", target.extension()));
            let mut encoder = Encoder::create(target, 48_000, DEFAULT_BITRATE, &output).unwrap();
            for block in tone(1.0, 48_000).chunks(512 * 2) {
                encoder.write(block).unwrap();
            }
            encoder.finish().unwrap();

            let mut decoder = crate::decode::open(&output, 48_000).unwrap();
            let mut frames = 0usize;
            while let Some(chunk) = decoder.next_chunk().unwrap() {
                frames += chunk.len() / 2;
            }
            // 编码器前后各有几十毫秒的延迟，不苛求精确到帧。
            assert!(
                frames > 48_000 * 4 / 5,
                "{} 只解回 {frames} 帧，不到 0.8 秒",
                target.label()
            );
            let _ = std::fs::remove_file(&output);
        }
    }

    #[test]
    fn higher_bitrate_makes_a_bigger_file() {
        if !ExportFormat::Aac.available() {
            eprintln!("跳过：本机 ffmpeg 没有 aac 编码器");
            return;
        }
        let encode = |bitrate: u16| {
            let output = temp_output(&format!("rate-{bitrate}.aac"));
            let mut encoder = Encoder::create(ExportFormat::Aac, 48_000, bitrate, &output).unwrap();
            for block in tone(1.0, 48_000).chunks(512 * 2) {
                encoder.write(block).unwrap();
            }
            encoder.finish().unwrap();
            let len = std::fs::metadata(&output).unwrap().len();
            let _ = std::fs::remove_file(&output);
            len
        };

        let low = encode(128);
        let high = encode(256);
        eprintln!("128 kbps → {low} 字节，256 kbps → {high} 字节");
        assert!(
            high > low * 3 / 2,
            "256 kbps 应当明显大于 128 kbps：{low} → {high}"
        );
    }
}
