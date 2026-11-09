//! 音频输出：cpal 在三个平台上的统一封装。
//!
//! 线程模型：
//!
//! ```text
//! 解码线程 ──push_slice──▶ 环形缓冲 ──pop_slice──▶ 设备回调（无锁、不分配）
//! ```
//!
//! 设备回调里只做三件事：读队列、乘音量、写设备格式。任何会阻塞的操作
//! （加锁、分配、IO）都不允许出现在这里 —— 一次 10ms 的卡顿就是一声爆音。

use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Context, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait as _};
use cpal::{FromSample, SizedSample};
use ringbuf::HeapRb;
use ringbuf::traits::Consumer as _;

use crate::dsp::Chain;
use crate::loudness::{Meter, Reading};
use crate::state::Shared;

/// 环形缓冲能存多少秒。2 秒足够吸收解码抖动，又不会让 seek 之后拖太久。
const BUFFER_SECONDS: f32 = 2.0;

pub type OutputProducer = ringbuf::Prod<Arc<HeapRb<f32>>>;
type OutputConsumer = ringbuf::Cons<Arc<HeapRb<f32>>>;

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

/// 实际打开的设备参数，UI 上会显示。
#[derive(Clone, Debug)]
pub struct OutputConfig {
    pub device: String,
    pub rate: u32,
    pub channels: u16,
    pub sample_format: String,
}

/// 打开默认输出设备，返回常驻的 stream、参数、以及给解码线程的写入端。
pub fn open(shared: &Arc<Shared>) -> anyhow::Result<(cpal::Stream, OutputConfig, OutputProducer)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("系统里没有可用的音频输出设备")?;
    let device_name = device.to_string();

    let supported = device
        .default_output_config()
        .with_context(|| format!("设备 {device_name} 没有可用的输出配置"))?;
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();

    let rate = config.sample_rate;
    let channels = config.channels;
    let capacity = (rate as f32 * channels as f32 * BUFFER_SECONDS) as usize;
    // 刻意用非 caching 的 `Prod`/`Cons`：`Caching` 版本会把写指针缓存在本地，
    // 音频回调要等到缓存刷出才看得见新数据 —— 那是几十毫秒的额外延迟。
    let ring = Arc::new(HeapRb::<f32>::new(capacity));
    let producer = ringbuf::Prod::new(ring.clone());
    let consumer = ringbuf::Cons::new(ring);

    // 认不全的格式会让**整个设备**上任何文件都不出声：以前只认 6 种，遇到
    // 24 位打包或 64 位浮点的设备就直接报错退出。宁可多写几个分支，也不要
    // 让用户看到「一首也放不了」。
    let stream = match sample_format {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::F64 => build::<f64>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::U16 => build::<u16>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::U32 => build::<u32>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::I64 => build::<i64>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::U64 => build::<u64>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::I8 => build::<i8>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::U8 => build::<u8>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::I24 => build::<cpal::I24>(&device, config, shared.clone(), consumer),
        cpal::SampleFormat::U24 => build::<cpal::U24>(&device, config, shared.clone(), consumer),
        other => bail!("这个设备的采样格式还不支持：{other:?}"),
    }?;

    stream.play().context("启动音频输出流失败")?;

    Ok((
        stream,
        OutputConfig {
            device: device_name,
            rate,
            channels,
            sample_format: format!("{sample_format:?}"),
        },
        producer,
    ))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: Arc<Shared>,
    mut consumer: OutputConsumer,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32> + 'static,
{
    let sample_rate = config.sample_rate;
    let fade_frames = ((sample_rate as f32 * SHORT_FADE_SECONDS).round() as usize).max(1);
    let out_channels = config.channels as usize;
    let mut scratch: Vec<f32> = Vec::new();
    let mut sink = [0f32; 2048];
    let mut played_frames: u64 = 0;
    let mut local_epoch = shared.seek_epoch.load(Ordering::Relaxed);
    let mut fade_epoch = shared.short_fade_epoch();
    let mut fade_stage = FadeStage::Idle;
    let mut fade_left = 0usize;
    // 响度表与效果链：状态都归回调所有，UI 只读原子量。
    // 采样率在开流时才知道，所以系数在这里按设备采样率算。
    let mut meter = Meter::new(sample_rate);
    let mut chain = Chain::new(sample_rate);
    let error_shared = shared.clone();

    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / out_channels.max(1);
                if frames == 0 {
                    return;
                }

                // seek / 切歌：把还没播的旧数据倒掉，否则会先听到一小段上一处的音频。
                if shared.flush.swap(false, Ordering::SeqCst) {
                    drain_queued(&mut consumer, &mut sink);
                    played_frames = 0;
                    local_epoch = shared.seek_epoch.load(Ordering::Relaxed);
                    // 旧位置的样本已经丢掉，响度表与效果链也得从零开始，
                    // 否则积分会跨曲累加、压缩器的包络会带着上一处的状态。
                    meter.reset();
                    chain.reset();
                    shared.publish_meter(Reading::SILENT);
                    if fade_stage != FadeStage::Idle {
                        fade_stage = FadeStage::Idle;
                        fade_left = 0;
                        shared
                            .set_short_fade_boundary_ms(shared.position_ms.load(Ordering::Relaxed));
                        shared.finish_short_fade(fade_epoch);
                    }
                }

                if !shared.should_render() {
                    data.fill(T::EQUILIBRIUM);
                    // 暂停 / 切歌时不能把混音线程卡在等淡化的循环里。
                    if fade_stage != FadeStage::Idle {
                        fade_stage = FadeStage::Idle;
                        fade_left = 0;
                        shared
                            .set_short_fade_boundary_ms(shared.position_ms.load(Ordering::Relaxed));
                        shared.finish_short_fade(fade_epoch);
                    }
                    return;
                }

                // 位置时钟跟着回调走：每写出去多少帧，时间就前进多少。
                let epoch = shared.seek_epoch.load(Ordering::Relaxed);
                if epoch != local_epoch {
                    local_epoch = epoch;
                    played_frames = 0;
                    meter.reset();
                    chain.reset();
                }

                // 混音线程只发一次序号；命令是串行处理的，不会和两个淡化叠在一起。
                let requested = shared.short_fade_epoch();
                if requested != fade_epoch {
                    fade_epoch = requested;
                    fade_stage = FadeStage::Out;
                    fade_left = fade_frames;
                }
                let start_ms = shared.position_ms.load(Ordering::Relaxed);
                let rate = shared.rate.load(Ordering::Relaxed).max(1) as f64;
                let speed = shared.speed() as f64;
                // 淡出结束那一帧会把时钟原点挪到切换点；本块剩下的静音不计入播放头，
                // 免得新 take 还没接上，显示位置先跑出去几毫秒。
                let mut frames_after_boundary = frames as u64;

                scratch.resize(frames * 2, 0.0);
                let got = consumer.pop_slice(&mut scratch[..frames * 2]);
                if got < frames * 2 {
                    // 欠载：缺的部分补静音。此时时间照走，进度条不会卡住。
                    scratch[got..frames * 2].fill(0.0);
                }

                // 每块同步一次效果参数；参数没变时 `sync` 直接返回。
                chain.sync(&shared.fx);
                // 重放增益属于「素材响度校正」，放在效果链之前；推子在效果之后。
                let replay = shared.replay_gain();
                let volume = shared.gain();
                for frame in 0..frames {
                    let mut fade_gain = 1.0f32;
                    if fade_stage == FadeStage::Out {
                        fade_gain = short_fade_gain(fade_stage, fade_left, fade_frames);
                        fade_left -= 1;
                        if fade_left == 0 {
                            // 淡出到头：旧缓冲全部倒掉，后面的帧改从新 take 重新取。
                            drain_queued(&mut consumer, &mut sink);
                            scratch[(frame + 1) * 2..frames * 2].fill(0.0);
                            let elapsed_ms =
                                ((frame as u64 + 1) as f64 * 1000.0 / rate * speed) as u64;
                            let boundary_ms = shared.loop_position_ms(start_ms + elapsed_ms);
                            shared.set_short_fade_boundary_ms(boundary_ms);
                            shared.rebase_clock(boundary_ms as f64 / 1000.0);
                            played_frames = 0;
                            frames_after_boundary = 0;
                            shared.finish_short_fade(fade_epoch);
                            fade_stage = FadeStage::In;
                            fade_left = fade_frames;
                        }
                    } else if fade_stage == FadeStage::In {
                        // 新 take 的样本一到就开始淡入；没到就保持静音、不推进坡度，
                        // 免得第一个样本从半坡冒出来又是一声咔嗒。
                        let got = consumer.pop_slice(&mut scratch[frame * 2..frame * 2 + 2]);
                        if got == 2 {
                            fade_gain = short_fade_gain(fade_stage, fade_left, fade_frames);
                            fade_left -= 1;
                            if fade_left == 0 {
                                fade_stage = FadeStage::Idle;
                            }
                        } else {
                            scratch[frame * 2..frame * 2 + 2].fill(0.0);
                            fade_gain = 0.0;
                        }
                    }

                    let raw_left = scratch[frame * 2] * replay;
                    let raw_right = scratch[frame * 2 + 1] * replay;
                    let (left, right) = chain.process(raw_left, raw_right);
                    // 响度测的是「听到的内容」：效果之后、推子之前。
                    // 用户拧音量不该改变这首曲子的读数，所以推子不参与。
                    if let Some(reading) = meter.push(left, right) {
                        shared.publish_meter(reading);
                    }
                    let left = left * volume * fade_gain;
                    let right = right * volume * fade_gain;
                    let base = frame * out_channels;
                    if out_channels == 1 {
                        data[base] = T::from_sample((left + right) * 0.5);
                    } else {
                        data[base] = T::from_sample(left);
                        data[base + 1] = T::from_sample(right);
                        for channel in 2..out_channels {
                            data[base + channel] = T::EQUILIBRIUM;
                        }
                    }
                }

                // 频谱图只要最近的一小段。
                if let Ok(mut viz) = shared.viz.try_lock() {
                    let take = frames.min(1024);
                    viz.clear();
                    viz.reserve(take);
                    for frame in 0..take {
                        viz.push((scratch[frame * 2] + scratch[frame * 2 + 1]) * 0.5);
                    }
                }

                played_frames += frames_after_boundary;
                let baseline = shared.baseline_ms.load(Ordering::Relaxed);
                // 变速播放时 1 秒真实时间走的是 `speed` 秒素材，位置时钟要跟着放大。
                let position_ms = baseline + (played_frames as f64 * 1000.0 / rate * speed) as u64;
                // DAW 循环不会让解码侧反复 seek；显示时钟在这里按区间折回。
                let position_ms = shared.loop_position_ms(position_ms);
                shared.position_ms.store(position_ms, Ordering::Relaxed);
            },
            move |error| {
                // 设备掉了（拔耳机、切默认设备）。交给 UI 重建，而不是只写一行日志。
                eprintln!("[output] 音频流错误: {error}");
                error_shared.report_output_error(error.to_string());
            },
            None,
        )
        .context("创建音频输出流失败")?;

    Ok(stream)
}

/// 当前系统默认输出设备名。轮询它能覆盖「设备没报错，但默认输出换了」的情况。
pub fn default_device_name() -> Option<String> {
    cpal::default_host()
        .default_output_device()
        .map(|device| device.to_string())
}

/// 列出可用输出设备（UI 里做设备选择时用）。
pub fn devices() -> Vec<String> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|iter| iter.map(|device| device.to_string()).collect())
        .unwrap_or_default()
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
