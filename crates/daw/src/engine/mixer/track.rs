//! 一条轨：持有该轨所有片段的流，按块把它们的样本累加进输出。

use crate::project::Track;
use crate::time::Frames;

use super::clip::ClipStream;

pub(super) struct TrackStream {
    pub(super) id: u64,
    pub(super) clips: Vec<ClipStream>,
    /// 已经乘上轨道增益与声像平衡的左右系数。
    pub(super) left_gain: f32,
    pub(super) right_gain: f32,
}

impl TrackStream {
    pub(super) fn new(track: &Track, any_solo: bool, project_rate: u32, from: Frames) -> Self {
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

    pub(super) fn mix_into(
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
