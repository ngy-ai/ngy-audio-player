//! 单个片段：按需解码、必要时重采样，并按淡化系数混进输出。
//!
//! 带样本级编辑的片段走另一条取样路：第一次混到它时把原始素材整段解成 PCM，
//! 再按 `crate::edit` 的映射表拼一次。两条路都从这里进 `mix_into`，所以实时
//! 播放、离线渲染、分轨导出（三者共用 `Mixer`）不会听到三种结果。

use std::path::Path;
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
    /// 编辑后的整段 PCM（懒生成，按 `cursor` 索引，不 drain）。
    /// `None` 表示这个片段没有样本级编辑，走原来的流式解码。
    edited: Option<Vec<f32>>,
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
            edited: None,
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
        if self.clip.has_edits() {
            self.ensure_edited()?;
        } else {
            self.ensure_ready(frames)?;
        }

        let edited_skip =
            |pcm: &[f32], cursor: Frames| (cursor as usize).saturating_mul(2).min(pcm.len());
        let available = match &self.edited {
            Some(pcm) => ((pcm.len() - edited_skip(pcm, self.cursor)) / 2).min(frames),
            None => (self.ready.len() / 2).min(frames),
        };
        let base = offset_in_block * 2;
        // 本块的「淡化 × 包络 × 自动交叉」先算成表：曲线要 match、包络要二分，
        // 每帧各来一次不值当，内层只留取值与相乘。
        if self.fade_table.len() < available {
            self.fade_table.resize(available, 1.0);
        }
        for index in 0..available {
            let position = self.cursor + index as u64;
            self.fade_table[index] = self
                .clip
                .shape_factor(position)
                .min(self.crossfade_gain(position));
        }
        if let Some(pcm) = &self.edited {
            let skip = edited_skip(pcm, self.cursor);
            accumulate(
                out,
                base,
                pcm,
                skip,
                available,
                self.clip_gain,
                &self.fade_table,
            );
        } else {
            accumulate(
                out,
                base,
                &self.ready,
                0,
                available,
                self.clip_gain,
                &self.fade_table,
            );
            self.ready.drain(..available * 2);
        }
        self.cursor += available as u64;
        Ok(())
    }

    /// 第一次混到带编辑的片段时，把素材整段解出来并套用映射表。
    ///
    /// 上限在这里再挡一次：即使工程是手工拼的、没走 `validate`，也不能让一个
    /// 两小时的素材吃满内存。错误信息给中文，不静默截断。
    fn ensure_edited(&mut self) -> anyhow::Result<()> {
        if self.edited.is_some() {
            return Ok(());
        }
        let source_len = self.clip.source_frames();
        let cap = crate::edit::max_source_frames(self.project_rate);
        if source_len > cap {
            anyhow::bail!(
                "片段「{}」的素材超过 {} 秒，暂不支持样本级编辑；请先在时间线上切分片段",
                self.clip.source.display(),
                crate::edit::MAX_EDIT_SECONDS
            );
        }
        let source = decode_source(
            &self.clip.source,
            self.project_rate,
            self.clip.offset,
            source_len,
        )?;
        let mut pcm = crate::edit::apply(&self.clip.edits, &source, source_len);
        // 切分出来的片段只保留编辑结果里自己那一段。先 apply 再截：规范化
        // 测的是整段电平，两半共用同一个系数，拼起来才与切分前一致。
        let (start, end) = self.clip.output_window();
        let from = (start as usize).saturating_mul(2).min(pcm.len());
        let len = (end as usize)
            .saturating_mul(2)
            .saturating_sub(from)
            .min(pcm.len() - from);
        if from > 0 || len < pcm.len() {
            pcm.drain(..from);
            pcm.truncate(len);
        }
        self.edited = Some(pcm);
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

/// 把一段样本按已经算好的系数累加进轨道缓冲。
///
/// 抽成自由函数而不是方法：`samples` 可能借自 `self.edited`，也可能借自
/// `self.ready`；方法调用会和后面 `self.ready.drain` 的可变借用打架。
fn accumulate(
    out: &mut [f32],
    base: usize,
    samples: &[f32],
    skip: usize,
    frames: usize,
    clip_gain: f32,
    fade_table: &[f32],
) {
    for index in 0..frames {
        let gain = clip_gain * fade_table[index];
        out[base + index * 2] += samples[skip + index * 2] * gain;
        out[base + index * 2 + 1] += samples[skip + index * 2 + 1] * gain;
    }
}

/// 解出 `[offset, offset + frames)` 这段原始素材，统一成工程采样率的交错 f32。
///
/// 和流式路径用同样的「先 seek 再重采样」顺序，缺的部分补零：编辑映射表
/// 里的坐标是绝对的，少一帧都会让后面整段错位。
fn decode_source(
    path: &Path,
    project_rate: u32,
    offset: Frames,
    frames: Frames,
) -> anyhow::Result<Vec<f32>> {
    let mut decoder = decode::open(path, project_rate)?;
    let spec = decoder.spec();
    if offset > 0 {
        decoder.seek(Duration::from_secs_f64(frames_to_seconds(
            offset,
            project_rate,
        )))?;
    }
    let mut resampler = if spec.rate != project_rate {
        Some(StreamResampler::new(spec.rate, project_rate, 2)?)
    } else {
        None
    };

    let need = (frames as usize).saturating_mul(2);
    let mut out = Vec::with_capacity(need);
    while out.len() < need {
        let Some(chunk) = decoder.next_chunk()? else {
            if let Some(resampler) = resampler.as_mut() {
                let mut tail = Vec::new();
                resampler.finish(&mut tail);
                out.extend_from_slice(&tail);
            }
            break;
        };
        match resampler.as_mut() {
            Some(resampler) => resampler.process(&chunk, &mut out),
            None => out.extend_from_slice(&chunk),
        }
    }
    out.truncate(need);
    out.resize(need, 0.0);
    Ok(out)
}
