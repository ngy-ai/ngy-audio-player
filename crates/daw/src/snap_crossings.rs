//! 时间线零交叉吸附的扫描层：把素材里的过零点换算成工程绝对帧。
//!
//! 这里的 `scan_source` 会真的解码、会分配，**只在 UI 的后台任务里调用**；
//! cpal 回调与混音线程都不碰它（[`crate::snap`] 仍然是零 IO 的纯函数）。
//! 扫描结果由界面按素材缓存，拖动时只读一张已经算好的 `Vec<Frames>`。
//!
//! v1 只处理「没有样本级编辑」的片段：有 `edits` / `edit_window` 时素材帧与
//! 时间线帧之间隔着一张映射表，硬套线性公式会给出错的吸附点，宁可降级不吸。

use std::path::Path;

use ngy_audio_engine::decode;
use ngy_audio_engine::dsp::zero_crossings;

use crate::project::Clip;
use crate::time::Frames;

/// 每个素材最多往前扫这么多秒。吸附是「拖动点附近」的事，没必要把整首
/// 两小时的录音解一遍；长素材剩下的部分自动降级为零交叉不参与。
pub const SCAN_LIMIT_SECONDS: f64 = 20.0;

/// 相邻候选至少隔这么多帧（48 kHz 下约 0.17 ms）。
/// 噪声和高次谐波会在几个样本里反复穿零，不抽稀会把候选刷到上万条。
const MIN_GAP: Frames = 8;
/// 单个素材的候选硬上限，防止界面侧的合并 / 排序失控。
const MAX_CROSSINGS: usize = 4_096;

/// 扫一个素材文件，返回**素材内**的正过零帧位置（已按工程采样率重采样）。
/// 打不开 / 解不动就报错，由调用方记成空结果并停止重试。
pub fn scan_source(path: &Path, rate: u32) -> anyhow::Result<Vec<Frames>> {
    let mut decoder = decode::open(path, rate)?;
    let limit_frames = (f64::from(rate) * SCAN_LIMIT_SECONDS).round().max(1.0) as usize;
    let limit_samples = limit_frames * 2; // 解码器统一输出交错双声道
    let mut samples = Vec::new();
    while let Some(chunk) = decoder.next_chunk()? {
        samples.extend_from_slice(&chunk);
        if samples.len() >= limit_samples {
            break;
        }
    }
    samples.truncate(limit_samples);

    let mut out = zero_crossings(&samples, 2);
    let mut last: Option<Frames> = None;
    out.retain(|&frame| {
        if last.is_some_and(|last| frame - last < MIN_GAP) {
            return false;
        }
        last = Some(frame);
        true
    });
    out.truncate(MAX_CROSSINGS);
    Ok(out)
}

/// 素材内过零点 → 工程绝对帧。
///
/// 片段从素材的 `offset` 处开始取，`rate` 是变速倍速（2.0 = 时间线走 1 帧、
/// 素材走 2 帧）；落在片段长度之外的候选不算。纯函数，能脱离文件单测。
pub fn project_crossings(clip: &Clip, source: &[Frames]) -> Vec<Frames> {
    if clip.has_edits() || clip.has_edit_window() || clip.length == 0 {
        return Vec::new();
    }
    let rate = f64::from(clip.rate.max(0.01));
    let offset = clip.offset as f64;
    let length = clip.length as f64;
    source
        .iter()
        .filter_map(|&frame| {
            let relative = (frame as f64 - offset) / rate;
            if relative < 0.0 || relative >= length {
                return None;
            }
            Some(clip.start.saturating_add(relative as u64))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ngy_audio_engine::export::{BitDepth, WavSink};

    use super::*;

    fn write_sine(tag: &str, rate: u32, freq: f32, seconds: f32) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "ngy-daw-crossing-{tag}-{}-{}.wav",
            std::process::id(),
            freq as u32
        ));
        let frames = (f64::from(rate) * f64::from(seconds)) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for index in 0..frames {
            let phase = index as f64 / f64::from(rate) * f64::from(freq) * std::f64::consts::TAU;
            let value = phase.sin() as f32 * 0.8;
            samples.push(value);
            samples.push(value);
        }
        let mut sink = WavSink::create(&path, rate, BitDepth::Bits16).expect("建 WAV");
        sink.write(&samples).expect("写样本");
        sink.finish().expect("收尾");
        path
    }

    #[test]
    fn scanning_a_sine_finds_one_crossing_per_cycle() {
        let rate = 48_000;
        let path = write_sine("scan", rate, 440.0, 0.25);
        let crossings = scan_source(&path, rate).expect("解码扫描");
        let _ = std::fs::remove_file(&path);

        // 0.25 秒 × 440 Hz = 110 次正过零，量化与抽稀允许少量误差。
        assert!(
            (105..=115).contains(&crossings.len()),
            "过零点数量不对：{}",
            crossings.len()
        );
        assert!(crossings.windows(2).all(|pair| pair[1] > pair[0]));
    }

    #[test]
    fn a_missing_source_is_an_error_not_a_fake_result() {
        let path = std::env::temp_dir().join("ngy-daw-crossing-does-not-exist.wav");
        assert!(scan_source(&path, 48_000).is_err());
    }

    #[test]
    fn projecting_crossings_respects_start_offset_and_rate() {
        let mut clip = Clip::new("a.wav".into(), 10_000, 48_000);
        clip.offset = 1_000;
        // 素材帧 1_000 正好是片段起点，2_000 → 片段内 1_000 帧。
        let source = [900, 1_000, 2_000, 100_000];
        assert_eq!(
            project_crossings(&clip, &source),
            vec![10_000, 11_000],
            "offset 之前与长度之后的候选都要丢掉"
        );

        clip.rate = 2.0;
        assert_eq!(
            project_crossings(&clip, &source),
            vec![10_000, 10_500],
            "两倍速时素材走两帧，时间线只走一帧"
        );
    }

    #[test]
    fn edited_clips_degrade_to_no_zero_crossings() {
        let mut clip = Clip::new("a.wav".into(), 0, 48_000);
        clip.edit_window = Some((0, 1_000));
        assert!(project_crossings(&clip, &[100, 200]).is_empty());
    }
}
