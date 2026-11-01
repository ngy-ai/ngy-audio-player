//! 用系统 ffmpeg 子进程编码。
//!
//! 解码那边已经有 `decode::ffmpeg`：同样是子进程、同样不链接 libav。
//! 这里只是把「读 PCM」换成「写文件」，所以参数少得多。

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{ChildStderr, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};

use super::{Progress, Source, TargetFormat};

/// 目标格式对应的编码参数与容器。
///
/// 编码器名不在这里：它由 [`TargetFormat::encoder`] 统一给，界面查可用性用的是同一份。
struct Encoding {
    /// 码率 / 质量之类的额外参数；`-c:a` 由调用方按 `encoder()` 填。
    args: &'static [&'static str],
    muxer: &'static str,
}

fn encoding(target: TargetFormat) -> Encoding {
    match target {
        // 内置编码器负责 WAV；走到这里说明调用方绕开了 `convert` 的分支，按 PCM 处理即可。
        TargetFormat::Wav => Encoding {
            args: &[],
            muxer: "wav",
        },
        TargetFormat::Aiff => Encoding {
            args: &[],
            muxer: "aiff",
        },
        TargetFormat::Caf => Encoding {
            args: &[],
            muxer: "caf",
        },
        TargetFormat::Au => Encoding {
            args: &[],
            muxer: "au",
        },
        TargetFormat::Wave64 => Encoding {
            args: &[],
            muxer: "w64",
        },
        TargetFormat::Flac => Encoding {
            args: &["-compression_level", "5"],
            muxer: "flac",
        },
        // ALAC 和 AAC 都装在 MP4 容器里，用扩展名区分（`.alac` / `.m4a`）。
        TargetFormat::Alac => Encoding {
            args: &[],
            muxer: "ipod",
        },
        TargetFormat::WavPack => Encoding {
            args: &[],
            muxer: "wv",
        },
        TargetFormat::Tta => Encoding {
            args: &[],
            muxer: "tta",
        },
        TargetFormat::Mp3 => Encoding {
            args: &[
                "-b:a",
                "320k",
                // 老播放器 / 车载机对 ID3v2.4 支持不好，统一写 2.3。
                "-id3v2_version",
                "3",
            ],
            muxer: "mp3",
        },
        TargetFormat::M4a => Encoding {
            args: &["-b:a", "256k"],
            muxer: "ipod",
        },
        TargetFormat::Ogg => Encoding {
            args: &["-q:a", "6"],
            muxer: "ogg",
        },
        TargetFormat::Opus => Encoding {
            args: &["-b:a", "192k"],
            muxer: "opus",
        },
        TargetFormat::Wma => Encoding {
            args: &["-b:a", "192k"],
            muxer: "asf",
        },
        TargetFormat::Ac3 => Encoding {
            args: &["-b:a", "384k"],
            muxer: "ac3",
        },
        TargetFormat::Eac3 => Encoding {
            args: &["-b:a", "384k"],
            muxer: "eac3",
        },
        TargetFormat::Mp2 => Encoding {
            args: &["-b:a", "192k"],
            muxer: "mp2",
        },
        TargetFormat::Spx => Encoding {
            args: &["-q:a", "8"],
            muxer: "spx",
        },
        // AMR 只有 8 kHz 单声道：源是什么样都得先下混、降采样。
        TargetFormat::Amr => Encoding {
            args: &["-b:a", "12.2k", "-ac", "1", "-ar", "8000"],
            muxer: "amr",
        },
    }
}

pub(super) fn encode(
    source: &Source,
    target: TargetFormat,
    output: &Path,
    cancel: &AtomicBool,
    progress: Progress<'_>,
) -> anyhow::Result<()> {
    let exe = crate::decode::ffmpeg::ffmpeg_path()
        .context("没有找到 ffmpeg：装一个（或设置 NGY_AUDIO_FFMPEG）就能转成这个格式")?
        .to_path_buf();
    let encoding = encoding(target);
    let encoder = target
        .encoder()
        .context("这个格式没有 ffmpeg 编码器，应当走内置路径")?;

    let mut command = crate::decode::ffmpeg::command(&exe);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    if let Some(window) = source.window {
        // 放在 -i 之前是 input seek：直接从目标附近的包开始，不必先解掉前面的内容。
        command.arg("-ss").arg(seconds(window.start));
    }
    command.arg("-i").arg(&source.path);
    if let Some(window) = source.window {
        command.arg("-t").arg(seconds(window.len()));
    }
    command
        // 只取第一条音轨：视频容器也能只导音频。
        .args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-map_metadata", "0"])
        .args(["-c:a", encoder])
        .args(encoding.args)
        // 机读进度走 stdout；日志留在 stderr，出错时才读。
        .args(["-progress", "pipe:1", "-nostats"])
        .args(["-f", encoding.muxer])
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .with_context(|| format!("启动 ffmpeg 失败：{}", exe.display()))?;
    let stderr_tail = match child.stderr.take() {
        Some(stderr) => drain_stderr(stderr),
        None => Arc::new(Mutex::new(String::new())),
    };
    let stdout = child.stdout.take().context("ffmpeg 的输出管道已关闭")?;

    let total = source
        .duration
        .map(|duration| duration.as_micros() as u64)
        .filter(|micros| *micros > 0);

    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("已取消");
        }
        if let Some(value) = line.strip_prefix("out_time_us=") {
            match (value.trim().parse::<u64>(), total) {
                (Ok(micros), Some(total)) => {
                    progress(Some((micros as f32 / total as f32).clamp(0.0, 1.0)))
                }
                _ => progress(None),
            }
        } else if line.trim() == "progress=end" {
            progress(Some(1.0));
        }
    }

    let status = child.wait().context("等待 ffmpeg 结束失败")?;
    if !status.success() {
        // ffmpeg 可能还在把错误写完，给它一点时间再读。
        std::thread::sleep(Duration::from_millis(30));
        let message = stderr_tail
            .lock()
            .map(|tail| tail.trim().to_string())
            .unwrap_or_default();
        if message.is_empty() {
            bail!("ffmpeg 退出码 {}", status.code().unwrap_or(-1));
        }
        bail!("{message}");
    }

    progress(Some(1.0));
    Ok(())
}

fn seconds(time: Duration) -> String {
    format!("{:.3}", time.as_secs_f64())
}

/// 把 stderr 读进一个环形尾巴：只保留最后 4KB，够看清失败原因又不占内存。
fn drain_stderr(mut stderr: ChildStderr) -> Arc<Mutex<String>> {
    let tail = Arc::new(Mutex::new(String::new()));
    let shared = tail.clone();
    std::thread::Builder::new()
        .name("ffmpeg-encode-stderr".into())
        .spawn(move || {
            let mut chunk = [0u8; 1024];
            while let Ok(read) = stderr.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                if let Ok(mut tail) = shared.lock() {
                    tail.push_str(&String::from_utf8_lossy(&chunk[..read]));
                    if tail.len() > 4096 {
                        let cut = tail.len() - 4096;
                        // 只按字符边界截断，避免把中文截成半个。
                        let cut = (cut..tail.len())
                            .find(|index| tail.is_char_boundary(*index))
                            .unwrap_or(tail.len());
                        tail.drain(..cut);
                    }
                }
            }
        })
        .ok();
    tail
}
