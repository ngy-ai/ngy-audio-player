//! 按块混音：每轨一个流，每流按时间线命中片段才产出样本。
//!
//! 这一层不碰线程和设备，输入是「当前块从哪里开始」，输出是一块填好的
//! 2 声道交错样本。单独拆出来是为了能脱离音频设备做单元测试。

use std::time::Duration;

use ngy_audio_engine::decode::{self, Decoder};
use ngy_audio_engine::resample::StreamResampler;

use crate::project::{Clip, Project, Track};
use crate::time::{Frames, frames_to_seconds};

pub(super) struct Mixer {
    tracks: Vec<TrackStream>,
    /// 下一块要从工程的哪一帧开始。
    position: Frames,
}

impl Mixer {
    /// 从 `from` 帧开始混。游标会直接对齐到该位置，不做「从头读再丢掉」。
    pub(super) fn new(project: &Project, from: Frames) -> Self {
        let any_solo = project.any_solo();
        Self {
            tracks: project
                .tracks
                .iter()
                .map(|track| TrackStream::new(track, any_solo, project.sample_rate, from))
                .collect(),
            position: from,
        }
    }

    pub(super) fn position(&self) -> Frames {
        self.position
    }

    /// 结构没变时只更新参数，别重开解码器。
    ///
    /// 拖增益 / 声像滑块会连续发很多次 `SetProject`，每次都重建全部解码器的话
    /// 声音会一顿一顿。这里检查「轨道身份 + 片段身份、位置、长度」，
    /// 都没变就只改系数；只要有一项变了就返回 `false`，让调用方整份重建。
    pub(super) fn update_from(&mut self, project: &Project) -> bool {
        if project.tracks.len() != self.tracks.len() {
            return false;
        }
        let any_solo = project.any_solo();

        for (stream, track) in self.tracks.iter_mut().zip(&project.tracks) {
            if stream.id != track.id {
                return false;
            }
            let clips: Vec<&Clip> = track.clips.iter().filter(|clip| clip.length > 0).collect();
            if stream.clips.len() != clips.len() {
                return false;
            }

            for (current, next) in stream.clips.iter_mut().zip(clips) {
                // 位置、素材偏移、长度决定了解码游标在哪，变一个就得重建。
                if current.clip.id != next.id
                    || current.clip.start != next.start
                    || current.clip.offset != next.offset
                    || current.clip.length != next.length
                {
                    return false;
                }
                // 淡入淡出和片段增益是纯系数，就地更新。
                current.clip.fade_in = next.fade_in;
                current.clip.fade_out = next.fade_out;
                current.clip_gain = next.gain_factor();
            }

            let gain = track.gain_factor(any_solo);
            let (left, right) = track.balance();
            stream.left_gain = gain * left;
            stream.right_gain = gain * right;
        }

        true
    }

    /// 混一块到 `out`（会被清空并填成 `frames * 2` 个样本）。
    pub(super) fn mix(&mut self, out: &mut Vec<f32>, frames: usize) -> anyhow::Result<()> {
        out.clear();
        out.resize(frames * 2, 0.0);

        let block_start = self.position;
        for track in &mut self.tracks {
            track.mix_into(out, block_start, frames)?;
        }

        // 多轨叠加很容易越过 0 dBFS。这里做软限幅而不是硬削顶：
        // 硬削顶会往素材里塞进大量奇次谐波，听感是刺耳的「炸」。
        for sample in out.iter_mut() {
            *sample = soft_limit(*sample);
        }

        self.position = block_start.saturating_add(frames as u64);
        Ok(())
    }
}

struct TrackStream {
    id: u64,
    clips: Vec<ClipStream>,
    /// 已经乘上轨道增益与声像平衡的左右系数。
    left_gain: f32,
    right_gain: f32,
}

impl TrackStream {
    fn new(track: &Track, any_solo: bool, project_rate: u32, from: Frames) -> Self {
        let gain = track.gain_factor(any_solo);
        let (left, right) = track.balance();
        // 同轨相邻片段重叠的地方做自动交叉淡化，不写进工程数据：
        // 拖动片段时重叠随位置变化，存下来反而会和用户手设的淡化打架。
        let overlaps = track.overlaps();
        Self {
            id: track.id,
            clips: track
                .clips
                .iter()
                .filter(|clip| clip.length > 0)
                .map(|clip| {
                    let cross_in = overlaps
                        .iter()
                        .find(|overlap| overlap.after == clip.id)
                        .map(|overlap| overlap.length)
                        .unwrap_or(0);
                    let cross_out = overlaps
                        .iter()
                        .find(|overlap| overlap.before == clip.id)
                        .map(|overlap| overlap.length)
                        .unwrap_or(0);
                    ClipStream::new(clip, project_rate, from, cross_in, cross_out)
                })
                .collect(),
            left_gain: gain * left,
            right_gain: gain * right,
        }
    }

    fn mix_into(
        &mut self,
        out: &mut [f32],
        block_start: Frames,
        block_frames: usize,
    ) -> anyhow::Result<()> {
        // 整轨静音时连解码都省了：独奏别的轨时这里最省。
        if self.left_gain == 0.0 && self.right_gain == 0.0 {
            return Ok(());
        }
        for clip in &mut self.clips {
            clip.mix_into(
                out,
                block_start,
                block_frames,
                self.left_gain,
                self.right_gain,
            )?;
        }
        Ok(())
    }
}

struct ClipStream {
    clip: Clip,
    project_rate: u32,
    /// 片段内已经混出的帧数。
    cursor: Frames,
    /// 片段自己的线性增益，避免每帧算一次 `powf`。
    clip_gain: f32,
    /// 与前一段重叠的长度，重叠区做淡入。
    cross_in: Frames,
    /// 与后一段重叠的长度，重叠区做淡出。
    cross_out: Frames,
    decoder: Option<Box<dyn Decoder>>,
    resampler: Option<StreamResampler>,
    /// 重采样之后、还没被混音取走的交错样本。
    ready: Vec<f32>,
    eof: bool,
}

impl ClipStream {
    fn new(
        clip: &Clip,
        project_rate: u32,
        from: Frames,
        cross_in: Frames,
        cross_out: Frames,
    ) -> Self {
        // 从 `from` 开始播时，片段内游标要跟着跳到对应位置，
        // 否则 seek 之后会先把片段开头再放一遍。
        let cursor = from.saturating_sub(clip.start).min(clip.length);
        Self {
            clip: clip.clone(),
            project_rate: project_rate.max(1),
            cursor,
            clip_gain: clip.gain_factor(),
            cross_in,
            cross_out,
            decoder: None,
            resampler: None,
            ready: Vec::new(),
            eof: false,
        }
    }

    /// 重叠区的等功率交叉淡化系数。
    ///
    /// 不相关信号做线性交叉会在中点掉 3 dB，`sin` 曲线让两段功率之和保持恒定。
    fn crossfade_gain(&self, position: Frames) -> f32 {
        let mut gain = 1.0f32;
        if self.cross_in > 0 && position < self.cross_in {
            let t = position as f32 / self.cross_in as f32;
            gain = (t * std::f32::consts::FRAC_PI_2).sin();
        }
        if self.cross_out > 0 {
            let remaining = self.clip.length.saturating_sub(position);
            if remaining < self.cross_out {
                let t = remaining as f32 / self.cross_out as f32;
                gain = gain.min((t * std::f32::consts::FRAC_PI_2).sin());
            }
        }
        gain
    }

    fn mix_into(
        &mut self,
        out: &mut [f32],
        block_start: Frames,
        block_frames: usize,
        left_gain: f32,
        right_gain: f32,
    ) -> anyhow::Result<()> {
        if self.cursor >= self.clip.length {
            return Ok(());
        }

        // 本块与片段区间 [start, end) 的交集。
        let block_end = block_start.saturating_add(block_frames as u64);
        let from = block_start.max(self.clip.start);
        let to = block_end.min(self.clip.end());
        if from >= to {
            return Ok(());
        }

        let offset_in_block = (from - block_start) as usize;
        let frames = (to - from) as usize;
        self.ensure_ready(frames)?;

        let available = (self.ready.len() / 2).min(frames);
        let base = offset_in_block * 2;
        for index in 0..available {
            let position = self.cursor + index as u64;
            // 手设的淡化和自动交叉各自衰减，取更小的那个：谁淡得多听谁的。
            let fade = self
                .clip
                .fade_factor(position)
                .min(self.crossfade_gain(position));
            let gain = self.clip_gain * fade;
            out[base + index * 2] += self.ready[index * 2] * gain * left_gain;
            out[base + index * 2 + 1] += self.ready[index * 2 + 1] * gain * right_gain;
        }
        self.ready.drain(..available * 2);
        self.cursor += available as u64;
        Ok(())
    }

    /// 保证 `ready` 里至少有 `frames` 帧。解不出来就保持现状，
    /// 由调用方按「有多少混多少」处理——宁可缺一块，也不要为了一轨卡住整条输出。
    fn ensure_ready(&mut self, frames: usize) -> anyhow::Result<()> {
        while self.ready.len() / 2 < frames && !self.eof {
            self.pump()?;
        }
        Ok(())
    }

    fn pump(&mut self) -> anyhow::Result<()> {
        if self.decoder.is_none() {
            self.open()?;
        }
        let Some(decoder) = self.decoder.as_mut() else {
            self.eof = true;
            return Ok(());
        };

        let Some(chunk) = decoder.next_chunk()? else {
            self.eof = true;
            // 重采样器里还压着 FFT 延迟内的尾巴，必须挤出来，否则片段尾音会断。
            if let Some(resampler) = self.resampler.as_mut() {
                let mut tail = Vec::new();
                resampler.finish(&mut tail);
                self.ready.extend_from_slice(&tail);
            }
            return Ok(());
        };

        match self.resampler.as_mut() {
            Some(resampler) => resampler.process(&chunk, &mut self.ready),
            None => self.ready.extend_from_slice(&chunk),
        }
        Ok(())
    }

    fn open(&mut self) -> anyhow::Result<()> {
        let mut decoder = decode::open(&self.clip.source, self.project_rate)?;
        let spec = decoder.spec();
        // `offset` 是工程帧，seek 要的是秒，这里换一次。
        let seek_frames = self.clip.offset.saturating_add(self.cursor);
        if seek_frames > 0 {
            decoder.seek(Duration::from_secs_f64(frames_to_seconds(
                seek_frames,
                self.project_rate,
            )))?;
        }
        if spec.rate != self.project_rate {
            self.resampler = Some(StreamResampler::new(spec.rate, self.project_rate, 2)?);
        }
        self.decoder = Some(decoder);
        Ok(())
    }
}

/// 软限幅：0.9 以下原样，以上平滑压到 1.0。
///
/// 和 `decode::to_stereo` 里的下混限幅是同一套思路，但那边是私有实现，
/// 这里不为了复用十行代码去动播放路径。
fn soft_limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let magnitude = sample.abs();
    if magnitude <= KNEE {
        return sample;
    }
    let over = (magnitude - KNEE) / (1.0 - KNEE);
    sample.signum() * (KNEE + (1.0 - KNEE) * over.tanh())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::BLOCK_FRAMES;
    use crate::project::Clip;
    use std::path::Path;

    const RATE: u32 = 48_000;

    fn sample(name: &str) -> Option<std::path::PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        path.is_file().then_some(path)
    }

    #[test]
    fn empty_project_mixes_silence() {
        let project = Project::new("空", RATE);
        let mut mixer = Mixer::new(&project, 0);
        let mut out = Vec::new();
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        assert_eq!(out.len(), BLOCK_FRAMES * 2);
        assert!(out.iter().all(|sample| *sample == 0.0));
        assert_eq!(mixer.position(), BLOCK_FRAMES as u64);
    }

    #[test]
    fn clip_before_its_start_stays_silent() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let mut project = Project::new("测试", RATE);
        let track = project.add_track("轨 1");
        let mut clip = Clip::new(source, RATE as u64, RATE as u64);
        clip.fade_in = 0;
        project.add_clip(track, clip);

        let mut mixer = Mixer::new(&project, 0);
        let mut out = Vec::new();
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        assert!(
            out.iter().all(|sample| *sample == 0.0),
            "片段起点之前不该有声音"
        );
    }

    #[test]
    fn clip_produces_sound_at_its_start() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let mut project = Project::new("测试", RATE);
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new(source, 0, RATE as u64));

        let mut mixer = Mixer::new(&project, 0);
        let mut out = Vec::new();
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        let peak = out
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.01, "片段起点处应该有声，实际峰值 {peak}");
    }

    #[test]
    fn seek_into_the_middle_skips_the_clip_head() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let mut project = Project::new("测试", RATE);
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new(source, 0, RATE as u64));

        let mut mixer = Mixer::new(&project, RATE as u64 / 2);
        let mut out = Vec::new();
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        let peak = out
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.01, "片段中段应该有声，实际峰值 {peak}");
    }

    #[test]
    fn muted_track_contributes_nothing() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let mut project = Project::new("测试", RATE);
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new(source, 0, RATE as u64));
        project.track_mut(track).unwrap().mute = true;

        let mut mixer = Mixer::new(&project, 0);
        let mut out = Vec::new();
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        assert!(out.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn update_from_reuses_streams_when_only_gain_changes() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let mut project = Project::new("测试", RATE);
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new(source, 0, RATE as u64));

        let mut mixer = Mixer::new(&project, 0);
        let before = mixer.tracks[0].left_gain;

        project.track_mut(track).unwrap().gain_db = -6.0;
        assert!(mixer.update_from(&project), "只改增益不该触发重建");
        assert!(mixer.tracks[0].left_gain < before, "增益应该变小");
    }

    #[test]
    fn update_from_rejects_clip_moves() {
        let Some(source) = sample("tone.wav") else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let mut project = Project::new("测试", RATE);
        let track = project.add_track("轨 1");
        let clip_id = project
            .add_clip(track, Clip::new(source, 0, RATE as u64))
            .unwrap();

        let mut mixer = Mixer::new(&project, 0);
        project.move_clip(clip_id, 4_800);
        assert!(
            !mixer.update_from(&project),
            "片段位置变了必须重建，否则解码游标会错位"
        );
    }

    #[test]
    fn update_from_rejects_track_count_changes() {
        let project = Project::new("测试", RATE);
        let mut mixer = Mixer::new(&project, 0);

        let mut bigger = project.clone();
        bigger.add_track("新轨");
        assert!(!mixer.update_from(&bigger));
    }

    #[test]
    fn soft_limit_keeps_loud_signals_in_range() {
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
        assert!(soft_limit(4.0) <= 1.0);
        assert!(soft_limit(-4.0) >= -1.0);
        assert!(soft_limit(0.95) > 0.9);
    }

    #[test]
    fn crossfade_in_rises_as_a_quarter_sine() {
        let clip = Clip::new("a.wav".into(), 0, 1000);
        let stream = ClipStream::new(&clip, RATE, 0, 1000, 0);

        assert!(stream.crossfade_gain(0).abs() < 1e-6, "起点应当静音");
        // 中点：sin(45°) ≈ 0.7071，两段功率加起来才恒定。
        assert!((stream.crossfade_gain(500) - 0.707_106_77).abs() < 1e-4);
        assert!(stream.crossfade_gain(999) > 0.999, "快到末端应当接近满音量");
    }

    #[test]
    fn crossfade_out_falls_to_silence_at_the_end() {
        let clip = Clip::new("a.wav".into(), 0, 1000);
        let stream = ClipStream::new(&clip, RATE, 0, 0, 1000);

        assert!(stream.crossfade_gain(0) > 0.999);
        assert!((stream.crossfade_gain(500) - 0.707_106_77).abs() < 1e-4);
        assert!(stream.crossfade_gain(1000).abs() < 1e-6);
    }
}
