//! 单个片段：按需解码、必要时重采样，并按淡化系数混进输出。

use std::time::Duration;

use ngy_audio_engine::decode::{self, Decoder};
use ngy_audio_engine::resample::StreamResampler;

use crate::engine::BLOCK_FRAMES;
use crate::project::Clip;
use crate::time::{Frames, frames_to_seconds};

pub(super) struct ClipStream {
    pub(super) clip: Clip,
    project_rate: u32,
    /// 片段内已经混出的帧数。
    cursor: Frames,
    /// 片段自己的线性增益，避免每帧算一次 `powf`。
    pub(super) clip_gain: f32,
    /// 与前一段重叠的长度，重叠区做淡入。
    cross_in: Frames,
    /// 与后一段重叠的长度，重叠区做淡出。
    cross_out: Frames,
    decoder: Option<Box<dyn Decoder>>,
    resampler: Option<StreamResampler>,
    /// 重采样之后、还没被混音取走的交错样本。
    ready: Vec<f32>,
    /// 本块每帧的手设淡化系数。曲线的分支与 `sin` 留在表外，
    /// 内层循环只剩取值与相乘；构造时按块长备好，不在混音里扩容。
    fade_table: Vec<f32>,
    eof: bool,
}

impl ClipStream {
    pub(super) fn new(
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
            fade_table: vec![1.0; BLOCK_FRAMES],
            eof: false,
        }
    }

    /// 重叠区的等功率交叉淡化系数。
    ///
    /// 不相关信号做线性交叉会在中点掉 3 dB，`sin` 曲线让两段功率之和保持恒定。
    pub(super) fn crossfade_gain(&self, position: Frames) -> f32 {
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

    /// 把本片段这一块的样本累加进轨道缓冲。
    ///
    /// 这里只乘片段自己的增益与淡化；推子、插入链、发送都由轨道层负责。
    pub(super) fn mix_into(
        &mut self,
        out: &mut [f32],
        block_start: Frames,
        block_frames: usize,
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
        // 本块的手设淡化系数先算成表：三种曲线各有各的算式，
        // 每帧一次 match + 乘幂不值当，内层只留取值。
        if self.fade_table.len() < available {
            self.fade_table.resize(available, 1.0);
        }
        for index in 0..available {
            self.fade_table[index] = self.clip.fade_factor(self.cursor + index as u64);
        }
        for index in 0..available {
            let position = self.cursor + index as u64;
            // 手设的淡化和自动交叉各自衰减，取更小的那个：谁淡得多听谁的。
            let fade = self.fade_table[index].min(self.crossfade_gain(position));
            let gain = self.clip_gain * fade;
            out[base + index * 2] += self.ready[index * 2] * gain;
            out[base + index * 2 + 1] += self.ready[index * 2 + 1] * gain;
        }
        self.ready.drain(..available * 2);
        self.cursor += available as u64;
        Ok(())
    }

    /// 测试用：解码器是不是已经打开。
    #[cfg(test)]
    pub(super) fn has_decoder(&self) -> bool {
        self.decoder.is_some()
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
