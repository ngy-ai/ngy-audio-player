//! 按「选区 + 增益 + 淡入淡出 + 峰值归一化」把一条曲目导出成 16 bit WAV。
//!
//! 编辑在这里是**非破坏性**的：源文件不动，处理只发生在导出这一遍。
//! 这也是播放器的合理边界——不做工程文件、不做多轨，只把选中的一段处理好交出去。
//!
//! 采样率保持源文件不变（和 `convert` 的 WAV 路径一致），只做增益、淡入淡出
//! 与量化。归一化需要知道峰值，所以要多解一遍——只在勾了归一化时发生。

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::convert::write_header;
use crate::decode;
use crate::meta::TimeWindow;

const CHANNELS: u16 = 2;
const BITS: u16 = 16;
const FRAME_BYTES: u64 = (CHANNELS as u64) * (BITS as u64) / 8;

/// 一次导出的参数。
#[derive(Clone, Debug)]
pub struct ExportPlan {
    pub source: PathBuf,
    /// 只导出这一段。`None` 表示整首。
    pub window: Option<TimeWindow>,
    /// 源曲目时长。缺省时导出前先数一遍帧数（淡出要用到总长）。
    pub duration: Option<Duration>,
    pub gain_db: f32,
    /// 淡入时长（秒）。
    pub fade_in: f32,
    /// 淡出时长（秒），从选区末尾往前算。
    pub fade_out: f32,
    /// 把峰值归一化到 `target_peak_db`。
    pub normalize: bool,
    pub target_peak_db: f32,
    pub output: PathBuf,
}

/// 导出。`progress` 收到 0..1 的比例。
pub fn export_wav(
    plan: &ExportPlan,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    let rate = decode::open_range(&plan.source, 48_000, plan.window)?
        .spec()
        .rate
        .max(1);

    // 总帧数：淡出要按它算位置。
    let total_frames = match plan.duration.filter(|duration| !duration.is_zero()) {
        Some(duration) => (duration.as_secs_f64() * rate as f64).round() as u64,
        None => count_frames(plan, cancel)?,
    };
    if total_frames == 0 {
        bail!("选中的区间是空的，没有可导出的内容");
    }

    let gain = if plan.normalize {
        let peak = peak_amplitude(plan, cancel)?;
        if peak <= 0.0 {
            1.0
        } else {
            let target = 10f32.powf(plan.target_peak_db.clamp(-60.0, 0.0) / 20.0);
            let factor = target / peak;
            10f32.powf(plan.gain_db.clamp(-60.0, 24.0) / 20.0) * factor.clamp(0.0, 64.0)
        }
    } else {
        10f32.powf(plan.gain_db.clamp(-60.0, 24.0) / 20.0)
    };

    let fade_in_frames = (plan.fade_in.max(0.0) * rate as f32) as u64;
    let fade_out_frames = (plan.fade_out.max(0.0) * rate as f32) as u64;

    let file = File::create(&plan.output)
        .with_context(|| format!("创建文件失败：{}", plan.output.display()))?;
    let mut writer = BufWriter::new(file);
    write_header(&mut writer, rate, 0).context("写入 WAV 头失败")?;

    let mut decoder = decode::open_range(&plan.source, 48_000, plan.window)?;
    let mut frames: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            // 半截文件没有用，删掉，别让用户以为导出成功了。
            drop(writer);
            let _ = std::fs::remove_file(&plan.output);
            bail!("已取消");
        }
        let Some(chunk) = decoder.next_chunk()? else {
            break;
        };

        let mut bytes = Vec::with_capacity(chunk.len() * 2);
        for frame in chunk.chunks_exact(2) {
            let fade = fade_factor(frames, total_frames, fade_in_frames, fade_out_frames);
            let left = frame[0] * gain * fade;
            let right = frame[1] * gain * fade;
            bytes.extend_from_slice(&quantize(left));
            bytes.extend_from_slice(&quantize(right));
            frames += 1;
        }
        writer.write_all(&bytes).context("写入 WAV 数据失败")?;

        if frames * FRAME_BYTES > u32::MAX as u64 {
            drop(writer);
            let _ = std::fs::remove_file(&plan.output);
            bail!("结果超过 4 GB，WAV 装不下；改用 FLAC 或 MP3");
        }
        progress((frames as f32 / total_frames as f32).clamp(0.0, 1.0));
    }

    writer.flush().context("写入 WAV 数据失败")?;
    let mut file = writer.into_inner().map_err(|error| error.into_error())?;
    file.seek(SeekFrom::Start(0)).context("回填 WAV 头失败")?;
    write_header(&mut file, rate, (frames * FRAME_BYTES) as u32).context("回填 WAV 头失败")?;
    file.flush().context("写入 WAV 数据失败")?;
    progress(1.0);
    Ok(())
}

fn quantize(sample: f32) -> [u8; 2] {
    let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
    value.to_le_bytes()
}

/// 淡入 / 淡出系数。两端同时生效时取更小的那个，交叉处不会叠成台阶。
fn fade_factor(position: u64, total: u64, fade_in: u64, fade_out: u64) -> f32 {
    let mut factor = 1.0f32;
    if fade_in > 0 && position < fade_in {
        factor = factor.min(position as f32 / fade_in as f32);
    }
    if fade_out > 0 {
        let remaining = total.saturating_sub(position);
        if remaining < fade_out {
            factor = factor.min(remaining as f32 / fade_out as f32);
        }
    }
    factor.clamp(0.0, 1.0)
}

/// 解码一遍数帧。只有拿不到时长时才走。
fn count_frames(plan: &ExportPlan, cancel: &AtomicBool) -> anyhow::Result<u64> {
    let mut decoder = decode::open_range(&plan.source, 48_000, plan.window)?;
    let mut frames = 0u64;
    while let Some(chunk) = decoder.next_chunk()? {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        frames += (chunk.len() / 2) as u64;
    }
    Ok(frames)
}

/// 解码一遍找峰值（原始素材，不含增益）。
fn peak_amplitude(plan: &ExportPlan, cancel: &AtomicBool) -> anyhow::Result<f32> {
    let mut decoder = decode::open_range(&plan.source, 48_000, plan.window)?;
    let mut peak = 0.0f32;
    while let Some(chunk) = decoder.next_chunk()? {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        for sample in chunk {
            peak = peak.max(sample.abs());
        }
    }
    Ok(peak)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn sample(name: &str) -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        path.is_file().then_some(path)
    }

    fn decode_all(path: &Path) -> Vec<f32> {
        let mut decoder = decode::open(path, 48_000).unwrap();
        let mut out = Vec::new();
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            out.extend_from_slice(&chunk);
        }
        out
    }

    #[test]
    fn fade_in_starts_from_silence() {
        assert_eq!(fade_factor(0, 100, 10, 0), 0.0);
        assert!((fade_factor(5, 100, 10, 0) - 0.5).abs() < 1e-6);
        assert_eq!(fade_factor(50, 100, 10, 0), 1.0);
    }

    #[test]
    fn fade_out_ends_at_silence() {
        assert_eq!(fade_factor(99, 100, 0, 10), 0.1);
        assert_eq!(fade_factor(100, 100, 0, 10), 0.0);
        assert_eq!(fade_factor(10, 100, 0, 10), 1.0);
    }

    #[test]
    fn export_applies_gain_and_fades() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output =
            std::env::temp_dir().join(format!("ngy-export-{}-{}.wav", std::process::id(), "gain"));
        let plan = ExportPlan {
            source,
            window: None,
            duration: Some(Duration::from_millis(1200)),
            gain_db: 0.0,
            fade_in: 0.2,
            fade_out: 0.2,
            normalize: true,
            target_peak_db: -3.0,
            output: output.clone(),
        };
        export_wav(&plan, &AtomicBool::new(false), |_| {}).unwrap();

        let samples = decode_all(&output);
        assert!(samples.len() > 1_000, "导出的文件是空的");
        // 开头 20ms 应该接近静音，中间应该接近 -3 dBFS。
        assert!(samples[..100].iter().all(|sample| sample.abs() < 0.1));
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(
            (peak - 0.708).abs() < 0.05,
            "归一化后峰值应约 -3 dBFS：{peak}"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn cancel_leaves_no_partial_file() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = std::env::temp_dir().join(format!(
            "ngy-export-{}-{}.wav",
            std::process::id(),
            "cancel"
        ));
        let plan = ExportPlan {
            source,
            window: None,
            duration: Some(Duration::from_millis(1200)),
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            normalize: false,
            target_peak_db: -1.0,
            output: output.clone(),
        };
        let cancel = AtomicBool::new(true);
        assert!(export_wav(&plan, &cancel, |_| {}).is_err());
        assert!(!output.exists(), "取消后不该留下半截文件");
    }
}
