//! 片段变速 / 变调的参数换算与离线处理。
//!
//! 变速用 WSOLA（`ngy_audio_engine::stretch`），音高不变；变调用「重采样 +
//! 时长补偿」：先把工程率重采样到 `工程率 / 变调比`（音高 ×p、时长 ÷p），
//! 再让 WSOLA 用 `rate / p` 的速度把时长拉回来。两者叠加时每输出一帧恰好
//! 消耗 `rate` 帧素材，时长与音高互不牵连。
//!
//! 实时与离线共用这套参数：流式路径把同样的阶段接在解码器后面，
//! 编辑过的片段整段解码后走 [`process`]。

use anyhow::Context as _;
use ngy_audio_engine::resample::StreamResampler;
use ngy_audio_engine::stretch::TimeStretch;

use crate::project::{MAX_PITCH, MAX_RATE, MIN_PITCH, MIN_RATE};

/// 离线处理时一次喂给伸缩器的块长（帧）。
const CHUNK_FRAMES: usize = 4096;

/// 片段需要的时间变换；`None` 表示 1 倍速且不变调，整条路完全旁路。
#[derive(Clone, Copy, Debug)]
pub(super) struct Fit {
    /// WSOLA 速度（输入帧 / 输出帧），已经含变调的时长补偿。
    pub(super) speed: f32,
    /// 变调重采样的目标采样率；`None` 表示不变调。
    pub(super) pitch_rate: Option<u32>,
    /// 每输出一帧要消耗的素材帧数，seek 时把输出游标换算成解码位置。
    pub(super) material_per_frame: f32,
}

impl Fit {
    pub(super) fn new(project_rate: u32, rate: f32, semitones: f32) -> Option<Self> {
        let rate = rate.clamp(MIN_RATE, MAX_RATE);
        let semitones = semitones.clamp(MIN_PITCH, MAX_PITCH);
        if (rate - 1.0).abs() < 1e-4 && semitones.abs() < 1e-4 {
            return None;
        }
        let ratio = 2f32.powf(semitones / 12.0);
        let pitch_rate = (semitones.abs() >= 1e-4)
            .then(|| ((project_rate as f32 / ratio).round() as u32).max(1));
        Some(Self {
            // 变速与变调的补偿相乘；0.5–2 倍速 × ±12 半音仍落在 0.25–4 内。
            speed: (rate / ratio).clamp(0.25, 4.0),
            pitch_rate,
            material_per_frame: rate,
        })
    }

    /// 变调需要的重采样器：工程率 → 工程率 / 变调比。
    pub(super) fn resampler(&self, project_rate: u32) -> anyhow::Result<Option<StreamResampler>> {
        match self.pitch_rate {
            Some(to) => StreamResampler::new(project_rate, to, 2)
                .map(Some)
                .context("初始化变调重采样器失败"),
            None => Ok(None),
        }
    }
}

/// 建一个与素材同采样率的伸缩器。`rate` 只用来定帧长，跟变调后的
/// 「名义采样率」无关：样本就是样本，WSOLA 只关心跳距。
pub(super) fn stretch(project_rate: u32, speed: f32) -> TimeStretch {
    TimeStretch::new(project_rate, 2, speed)
}

/// 把整段工程率 PCM 做一次变速 / 变调。
pub(super) fn process(pcm: Vec<f32>, project_rate: u32, fit: &Fit) -> anyhow::Result<Vec<f32>> {
    let mut stretch = stretch(project_rate, fit.speed);
    let mut out = Vec::with_capacity(pcm.len());
    match fit.resampler(project_rate)? {
        Some(mut resampler) => {
            let mut pitched = Vec::new();
            for chunk in pcm.chunks(CHUNK_FRAMES * 2) {
                pitched.clear();
                resampler.process(chunk, &mut pitched);
                stretch.push(&pitched, &mut out);
            }
            resampler.finish(&mut pitched);
            stretch.push(&pitched, &mut out);
        }
        None => {
            for chunk in pcm.chunks(CHUNK_FRAMES * 2) {
                stretch.push(chunk, &mut out);
            }
        }
    }
    stretch.finish(&mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_is_bypassed() {
        assert!(Fit::new(48_000, 1.0, 0.0).is_none());
    }

    #[test]
    fn half_speed_doubles_the_output_per_frame() {
        let fit = Fit::new(48_000, 0.5, 0.0).unwrap();
        assert!((fit.material_per_frame - 0.5).abs() < 1e-6);
        assert!((fit.speed - 0.5).abs() < 1e-6);
        assert!(fit.pitch_rate.is_none(), "不变调就不该插入重采样器");
    }

    #[test]
    fn an_octave_up_cancels_the_stretch() {
        // +12 半音先把素材压成一半，WSOLA 再按 0.5 倍速拉回来：
        // 在 1 倍速下两者正好抵消，只剩音高翻倍。
        let fit = Fit::new(48_000, 1.0, 12.0).unwrap();
        assert_eq!(fit.pitch_rate, Some(24_000));
        assert!((fit.speed - 0.5).abs() < 1e-6);
    }

    #[test]
    fn tempo_and_pitch_compose() {
        let fit = Fit::new(48_000, 2.0, 12.0).unwrap();
        assert!((fit.material_per_frame - 2.0).abs() < 1e-6);
        assert!(
            (fit.speed - 1.0).abs() < 1e-6,
            "两倍速 + 升八度：只重采样、不伸缩"
        );
    }
}
