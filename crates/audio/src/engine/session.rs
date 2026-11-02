//! 一次播放会话：解码器 + 重采样器 + 缓冲尾巴。
//!
//! 会话归解码线程所有。变速靠改重采样比例实现，所以会话要记住源流参数，
//! 改速度时才能按新比例重建重采样器。

use std::sync::Arc;
use std::time::Instant;

use crate::decode::{self, Decoder, StreamSpec};
use crate::resample::StreamResampler;
use crate::state::Shared;
use crate::stretch::TimeStretch;

use super::Track;

pub(super) struct Session {
    pub(super) decoder: Box<dyn Decoder>,
    /// 源流参数：变速时要按它重建重采样器。
    pub(super) spec: StreamSpec,
    pub(super) resampler: Option<StreamResampler>,
    /// 变速用的时间伸缩器。1 倍速时为 `None`，完全不占 CPU。
    pub(super) stretch: Option<TimeStretch>,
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
    stretch: Option<TimeStretch>,
}

/// 重采样器只负责「源采样率 → 设备采样率」，和速度无关。
///
/// 速度交给 [`crate::stretch::TimeStretch`]：改重采样比例会让音调跟着变，
/// 那是磁带机效果，不是播放器该有的。
pub(super) fn build_resampler(
    spec: StreamSpec,
    target_rate: u32,
) -> anyhow::Result<Option<StreamResampler>> {
    if spec.rate == target_rate {
        return Ok(None);
    }
    Ok(Some(StreamResampler::new(
        spec.rate,
        target_rate,
        spec.channels.max(1) as usize,
    )?))
}

/// 速度不是 1 才建伸缩器：1 倍速时完全旁路，连一次拷贝都不做。
pub(super) fn build_stretch(spec: StreamSpec, speed: f32) -> Option<TimeStretch> {
    ((speed - 1.0).abs() > 0.001).then(|| TimeStretch::new(spec.rate, spec.channels, speed))
}

/// 打开一条解码流，但不碰任何共享状态 —— 给「提前读下一首」用。
pub(super) fn prepare_session(
    track: &Track,
    target_rate: u32,
    speed: f32,
) -> anyhow::Result<Prepared> {
    let decoder = decode::open_range(&track.path, target_rate, track.window)?;
    let spec = decoder.spec();
    let resampler = build_resampler(spec, target_rate)?;
    let stretch = build_stretch(spec, speed);
    Ok(Prepared {
        decoder,
        spec,
        resampler,
        stretch,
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
        stretch: prepared.stretch,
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
    fn same_rate_needs_no_resampler() {
        let spec = StreamSpec {
            rate: 48_000,
            channels: 2,
        };
        assert!(build_resampler(spec, 48_000).unwrap().is_none());
        assert!(build_resampler(spec, 44_100).unwrap().is_some());
    }

    #[test]
    fn only_non_default_speed_needs_a_stretcher() {
        let spec = StreamSpec {
            rate: 48_000,
            channels: 2,
        };
        assert!(build_stretch(spec, 1.0).is_none());
        assert!(build_stretch(spec, 1.5).is_some());
        assert!(build_stretch(spec, 0.5).is_some());
    }
}
