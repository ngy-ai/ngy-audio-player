//! 一次播放会话：解码器 + 重采样器 + 缓冲尾巴。
//!
//! 会话归解码线程所有。变速靠改重采样比例实现，所以会话要记住源流参数，
//! 改速度时才能按新比例重建重采样器。

use std::sync::Arc;
use std::time::Instant;

use crate::decode::{self, Decoder, StreamSpec};
use crate::resample::StreamResampler;
use crate::state::Shared;

use super::Track;

pub(super) struct Session {
    pub(super) decoder: Box<dyn Decoder>,
    /// 源流参数：变速时要按它重建重采样器。
    pub(super) spec: StreamSpec,
    pub(super) resampler: Option<StreamResampler>,
    /// 上次没塞进环形缓冲的样本（缓冲满时会出现）。
    pub(super) pending: Vec<f32>,
    pub(super) finished: bool,
    /// 解码完毕、缓冲已空，等这一小段时间再判定「播完」，
    /// 免得设备缓冲里最后几十毫秒还没出声就被切歌。
    pub(super) drain_deadline: Option<Instant>,
    /// 这一首是否已经尝试过预读下一首。放在会话里，换歌时自动归零。
    pub(super) prefetch_attempted: bool,
}

/// 已经打开、还没接上播放的下一首。
///
/// 预读的全部意义在于「提前」：等当前这首放完再打开文件，那几十毫秒就是
/// 用户听到的空隙。
pub(super) struct Prepared {
    decoder: Box<dyn Decoder>,
    spec: StreamSpec,
    resampler: Option<StreamResampler>,
}

/// 按播放速度算重采样目标。
///
/// 变速就是改这个比例：设备仍按 `target_rate` 消费，重采样器多吐或少吐，
/// 素材就快放或慢放。代价是音调跟着变（磁带效应），不是时间伸缩。
pub(super) fn resample_target(target_rate: u32, speed: f32) -> u32 {
    ((target_rate as f32 * speed).round() as u32).clamp(8_000, 384_000)
}

pub(super) fn build_resampler(
    spec: StreamSpec,
    target_rate: u32,
    speed: f32,
) -> anyhow::Result<Option<StreamResampler>> {
    let target = resample_target(target_rate, speed);
    if spec.rate == target {
        return Ok(None);
    }
    Ok(Some(StreamResampler::new(
        spec.rate,
        target,
        spec.channels.max(1) as usize,
    )?))
}

/// 打开一条解码流，但不碰任何共享状态 —— 给「提前读下一首」用。
pub(super) fn prepare_session(
    track: &Track,
    target_rate: u32,
    speed: f32,
) -> anyhow::Result<Prepared> {
    let decoder = decode::open_range(&track.path, target_rate, track.window)?;
    let spec = decoder.spec();
    let resampler = build_resampler(spec, target_rate, speed)?;
    Ok(Prepared {
        decoder,
        spec,
        resampler,
    })
}

pub(super) fn start_session(
    shared: &Arc<Shared>,
    track: Track,
    target_rate: u32,
    speed: f32,
) -> Option<Session> {
    shared.begin_load(track.clone());
    match prepare_session(&track, target_rate, speed) {
        Ok(prepared) => Some(activate(shared, &track, prepared)),
        Err(error) => {
            shared.set_error(format!("{error:#}"));
            None
        }
    }
}

/// 无缝接上已经预读好的下一首：不经过 Loading，输出不会停。
pub(super) fn start_session_seamless(
    shared: &Arc<Shared>,
    track: Track,
    prepared: Prepared,
) -> Session {
    shared.begin_seamless_load(track.clone());
    activate(shared, &track, prepared)
}

fn activate(shared: &Arc<Shared>, track: &Track, prepared: Prepared) -> Session {
    let duration_ms = track.duration.map(|d| d.as_millis() as u64).unwrap_or(0);
    shared.mark_ready(prepared.decoder.backend(), duration_ms);
    Session {
        decoder: prepared.decoder,
        spec: prepared.spec,
        resampler: prepared.resampler,
        pending: Vec::new(),
        finished: false,
        drain_deadline: None,
        prefetch_attempted: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_scales_the_resample_target() {
        assert_eq!(resample_target(48_000, 1.0), 48_000);
        assert_eq!(resample_target(48_000, 2.0), 96_000);
        assert_eq!(resample_target(48_000, 0.5), 24_000);
        // 极端值也不能算出 0 Hz 或离谱的比率。
        assert_eq!(resample_target(8_000, 0.25), 8_000);
        assert_eq!(resample_target(192_000, 4.0), 384_000);
    }

    #[test]
    fn unchanged_speed_needs_no_resampler() {
        let spec = StreamSpec {
            rate: 48_000,
            channels: 2,
        };
        assert!(build_resampler(spec, 48_000, 1.0).unwrap().is_none());
        assert!(build_resampler(spec, 48_000, 1.5).unwrap().is_some());
    }
}
