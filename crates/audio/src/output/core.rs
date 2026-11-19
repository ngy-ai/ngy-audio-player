//! 与设备格式无关的渲染核心：环形缓冲 → 淡化 / 效果 / 响度 → 交错立体声。
//!
//! 共享（cpal）与独占（WASAPI）两条后端只管「把这段 f32 写成设备格式」，
//! 取样、淡化、时钟、响度表、效果链都收在这里 —— 两条后端不可能听出两种结果。

use std::sync::Arc;
use std::sync::atomic::Ordering;

use ringbuf::traits::Consumer as _;

use crate::dsp::Chain;
use crate::loudness::{Meter, Reading};
use crate::state::Shared;

use super::OutputConsumer;

/// 结构切换（换 take）时给输出留的短淡化。5 ms 足够盖住波形跳变，
/// 又不至于让人听出明显的音量凹口。
const SHORT_FADE_SECONDS: f32 = 0.005;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FadeStage {
    Idle,
    Out,
    In,
}

/// 把环形缓冲里还没播的样本倒掉。读指针只归回调所有，所以只能在这里做。
fn drain_queued(consumer: &mut OutputConsumer, sink: &mut [f32]) {
    let mut drained = 0;
    loop {
        let read = consumer.pop_slice(sink);
        if read == 0 {
            break;
        }
        drained += read;
        // 上限只是防呆阀：必须大于环形缓冲总容量（2 秒 × 声道数）。
        if drained > sink.len() * 256 {
            break;
        }
    }
}

/// 短淡化的逐帧增益：淡出从 1 降到接近 0，淡入从 0 升到接近 1。
fn short_fade_gain(stage: FadeStage, left: usize, total: usize) -> f32 {
    match stage {
        FadeStage::Idle => 1.0,
        FadeStage::Out => left as f32 / total as f32,
        FadeStage::In => (total - left) as f32 / total as f32,
    }
}

/// 输出侧的渲染状态。读指针、淡化进度、时钟、效果链都归调用它的那条线程所有，
/// 所以这里全是普通字段，没有一个锁；跨线程只经 `Shared` 的原子量。
pub(super) struct RenderCore {
    shared: Arc<Shared>,
    consumer: OutputConsumer,
    /// 本块的交错立体声输出，长度 `2 * frames`。
    block: Vec<f32>,
    /// 环形缓冲取出来的原始样本（效果与推子之前），频谱图与淡化倒数据都用它。
    scratch: Vec<f32>,
    sink: [f32; 2048],
    played_frames: u64,
    local_epoch: u64,
    fade_epoch: u64,
    fade_stage: FadeStage,
    fade_left: usize,
    fade_frames: usize,
    meter: Meter,
    chain: Chain,
    /// 设备采样率。位置时钟按它把写出的帧数换成毫秒。
    rate: f64,
}

impl RenderCore {
    pub(super) fn new(shared: Arc<Shared>, consumer: OutputConsumer, device_rate: u32) -> Self {
        let rate = f64::from(device_rate.max(1));
        let fade_frames = ((device_rate as f32 * SHORT_FADE_SECONDS).round() as usize).max(1);
        // 响度表与效果链：状态都归渲染侧所有，UI 只读原子量。
        // 采样率在开流时才知道，所以系数在这里按设备采样率算。
        let mut core = Self {
            consumer,
            meter: Meter::new(device_rate.max(1)),
            chain: Chain::new(device_rate.max(1)),
            shared: shared.clone(),
            block: Vec::new(),
            scratch: Vec::new(),
            sink: [0f32; 2048],
            played_frames: 0,
            local_epoch: shared.seek_epoch.load(Ordering::Relaxed),
            fade_epoch: shared.short_fade_epoch(),
            fade_stage: FadeStage::Idle,
            fade_left: 0,
            fade_frames,
            rate,
        };
        // 块大小由设备给，第一次渲染前就按 2 秒预留，避免起播时反复扩容。
        core.block.reserve(4096);
        core.scratch.reserve(4096);
        core
    }

    /// 渲染 `frames` 帧，返回交错立体声切片（长度恰好 `2 * frames`）。
    ///
    /// 同时推进播放时钟、响度表与频谱图 —— 这些都是「设备拿走了多少样本」的副作用，
    /// 两条后端都要有。
    pub(super) fn render(&mut self, frames: usize) -> &[f32] {
        let shared = self.shared.clone();
        self.block.resize(frames * 2, 0.0);
        let samples = frames * 2;

        // seek / 切歌：把还没播的旧数据倒掉，否则会先听到一小段上一处的音频。
        if shared.flush.swap(false, Ordering::SeqCst) {
            drain_queued(&mut self.consumer, &mut self.sink);
            self.played_frames = 0;
            self.local_epoch = shared.seek_epoch.load(Ordering::Relaxed);
            // 旧位置的样本已经丢掉，响度表与效果链也得从零开始，
            // 否则积分会跨曲累加、压缩器的包络会带着上一处的状态。
            self.meter.reset();
            self.chain.reset();
            shared.publish_meter(Reading::SILENT);
            if self.fade_stage != FadeStage::Idle {
                self.fade_stage = FadeStage::Idle;
                self.fade_left = 0;
                shared.set_short_fade_boundary_ms(shared.position_ms.load(Ordering::Relaxed));
                shared.finish_short_fade(self.fade_epoch);
            }
        }

        if !shared.should_render() {
            self.block.fill(0.0);
            // 暂停 / 切歌时不能把混音线程卡在等淡化的循环里。
            if self.fade_stage != FadeStage::Idle {
                self.fade_stage = FadeStage::Idle;
                self.fade_left = 0;
                shared.set_short_fade_boundary_ms(shared.position_ms.load(Ordering::Relaxed));
                shared.finish_short_fade(self.fade_epoch);
            }
            return &self.block[..samples];
        }

        // 位置时钟跟着写出帧数走：每写出去多少帧，时间就前进多少。
        let epoch = shared.seek_epoch.load(Ordering::Relaxed);
        if epoch != self.local_epoch {
            self.local_epoch = epoch;
            self.played_frames = 0;
            self.meter.reset();
            self.chain.reset();
        }

        // 混音线程只发一次序号；命令是串行处理的，不会和两个淡化叠在一起。
        let requested = shared.short_fade_epoch();
        if requested != self.fade_epoch {
            self.fade_epoch = requested;
            self.fade_stage = FadeStage::Out;
            self.fade_left = self.fade_frames;
        }
        let start_ms = shared.position_ms.load(Ordering::Relaxed);
        let rate = self.rate;
        let speed = shared.speed() as f64;
        // 淡出结束那一帧会把时钟原点挪到切换点；本块剩下的静音不计入播放头，
        // 免得新 take 还没接上，显示位置先跑出去几毫秒。
        let mut frames_after_boundary = frames as u64;

        self.scratch.resize(samples, 0.0);
        let got = self.consumer.pop_slice(&mut self.scratch[..samples]);
        if got < samples {
            // 欠载：缺的部分补静音。此时时间照走，进度条不会卡住。
            self.scratch[got..samples].fill(0.0);
        }

        // 每块同步一次效果参数；参数没变时 `sync` 直接返回。
        self.chain.sync(&shared.fx);
        // 重放增益属于「素材响度校正」，放在效果链之前；推子在效果之后。
        let replay = shared.replay_gain();
        let volume = shared.gain();
        for frame in 0..frames {
            let mut fade_gain = 1.0f32;
            if self.fade_stage == FadeStage::Out {
                fade_gain = short_fade_gain(self.fade_stage, self.fade_left, self.fade_frames);
                self.fade_left -= 1;
                if self.fade_left == 0 {
                    // 淡出到头：旧缓冲全部倒掉，后面的帧改从新 take 重新取。
                    drain_queued(&mut self.consumer, &mut self.sink);
                    self.scratch[(frame + 1) * 2..samples].fill(0.0);
                    let elapsed_ms = ((frame as u64 + 1) as f64 * 1000.0 / rate * speed) as u64;
                    let boundary_ms = shared.loop_position_ms(start_ms + elapsed_ms);
                    shared.set_short_fade_boundary_ms(boundary_ms);
                    shared.rebase_clock(boundary_ms as f64 / 1000.0);
                    self.played_frames = 0;
                    frames_after_boundary = 0;
                    shared.finish_short_fade(self.fade_epoch);
                    self.fade_stage = FadeStage::In;
                    self.fade_left = self.fade_frames;
                }
            } else if self.fade_stage == FadeStage::In {
                // 新 take 的样本一到就开始淡入；没到就保持静音、不推进坡度，
                // 免得第一个样本从半坡冒出来又是一声咔嗒。
                let got = self
                    .consumer
                    .pop_slice(&mut self.scratch[frame * 2..frame * 2 + 2]);
                if got == 2 {
                    fade_gain = short_fade_gain(self.fade_stage, self.fade_left, self.fade_frames);
                    self.fade_left -= 1;
                    if self.fade_left == 0 {
                        self.fade_stage = FadeStage::Idle;
                    }
                } else {
                    self.scratch[frame * 2..frame * 2 + 2].fill(0.0);
                    fade_gain = 0.0;
                }
            }

            let raw_left = self.scratch[frame * 2] * replay;
            let raw_right = self.scratch[frame * 2 + 1] * replay;
            let (left, right) = self.chain.process(raw_left, raw_right);
            // 响度测的是「听到的内容」：效果之后、推子之前。
            // 用户拧音量不该改变这首曲子的读数，所以推子不参与。
            if let Some(reading) = self.meter.push(left, right) {
                shared.publish_meter(reading);
            }
            let left = left * volume * fade_gain;
            let right = right * volume * fade_gain;
            self.block[frame * 2] = left;
            self.block[frame * 2 + 1] = right;
        }

        // 频谱图只要最近的一小段。
        if let Ok(mut viz) = shared.viz.try_lock() {
            let take = frames.min(1024);
            viz.clear();
            viz.reserve(take);
            for frame in 0..take {
                viz.push((self.scratch[frame * 2] + self.scratch[frame * 2 + 1]) * 0.5);
            }
        }

        self.played_frames += frames_after_boundary;
        let baseline = shared.baseline_ms.load(Ordering::Relaxed);
        // 变速播放时 1 秒真实时间走的是 `speed` 秒素材，位置时钟要跟着放大。
        let position_ms = baseline + (self.played_frames as f64 * 1000.0 / rate * speed) as u64;
        // DAW 循环不会让解码侧反复 seek；显示时钟在这里按区间折回。
        let position_ms = shared.loop_position_ms(position_ms);
        shared.position_ms.store(position_ms, Ordering::Relaxed);
        &self.block[..samples]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_fade_starts_and_ends_at_the_right_gain() {
        let total = 240;
        assert_eq!(short_fade_gain(FadeStage::Idle, total, total), 1.0);
        assert_eq!(short_fade_gain(FadeStage::Out, total, total), 1.0);
        assert!(short_fade_gain(FadeStage::Out, 1, total) > 0.0);
        assert!(short_fade_gain(FadeStage::Out, 1, total) < 0.01);
        assert_eq!(short_fade_gain(FadeStage::In, total, total), 0.0);
        assert!(short_fade_gain(FadeStage::In, 1, total) > 0.99);
    }

    #[test]
    fn five_ms_is_at_least_one_frame_at_common_rates() {
        for rate in [44_100u32, 48_000, 96_000] {
            let frames = ((rate as f32 * SHORT_FADE_SECONDS).round() as usize).max(1);
            assert!((220..=480).contains(&frames), "{rate} Hz 下 {frames} 帧");
        }
    }
}
