//! 音频输入：cpal 在三个平台上的录音封装，和 [`crate::output`] 对称。
//!
//! 线程模型：
//!
//! ```text
//! 设备回调（无锁、不分配）──push_slice──▶ 环形缓冲 ──read──▶ 录音 / 写盘线程
//! ```
//!
//! 设备回调里只做三件事：读设备格式、映射成 2 声道 f32、写环形缓冲。加锁、
//! 分配、IO 一律不做 —— 录音回调被卡住会直接丢样本，补不回来。
//!
//! **采样率**：回调里不做重采样。rubato 的流式接口会在 `process` 里扩容，
//! 放进实时回调就是一次分配；所以这里交付的是**设备采样率**的样本，
//! [`InputConfig::rate`] 如实报告设备率，录音侧在消费端（非实时线程）再转到
//! 工程率。两端各做一半的换算更容易错位，这条规则写死在这里。
//!
//! **声道**：统一成 2 声道交错 f32。单声道设备复制到左右；多声道只取前两路。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait as _};
use cpal::{FromSample, Sample as _, SizedSample};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer as _, Observer as _, Producer as _};

/// 环形缓冲能存多少秒。留 2 秒，录音线程偶尔被系统调度拖一下也不丢样本。
const BUFFER_SECONDS: f32 = 2.0;

/// 回调里一次处理的帧数。栈上缓冲，避免在实时线程里分配。
const SCRATCH_FRAMES: usize = 512;

type InputConsumer = ringbuf::Cons<Arc<HeapRb<f32>>>;

/// 实际打开的输入参数。`rate` 是设备采样率，不是工程采样率。
#[derive(Clone, Debug)]
pub struct InputConfig {
    pub device: String,
    pub rate: u32,
    pub channels: u16,
    pub sample_format: String,
}

/// 打开着的录音流。
///
/// 丢掉它等于关麦克风；`stream` 也负责在后台把样本推进环形缓冲。
pub struct InputProducer {
    /// 必须一直持有：stream drop 后回调就停了。
    stream: cpal::Stream,
    config: InputConfig,
    consumer: InputConsumer,
    /// 流错误回调（不是实时音频回调）留给 UI 的原因。
    errors: Arc<Mutex<Option<String>>>,
    /// 环形缓冲满时丢掉的帧数，用来提示「录音线程跟不上了」。
    dropped: Arc<AtomicU64>,
}

impl InputProducer {
    pub fn config(&self) -> &InputConfig {
        &self.config
    }

    /// 从环形缓冲取样本（2 声道交错），返回实际取到的样本数，不是帧数。
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        self.consumer.pop_slice(out)
    }

    /// 缓冲里还压着多少样本（2 声道交错）。
    pub fn available(&self) -> usize {
        self.consumer.occupied_len()
    }

    /// 缓冲满时丢掉的帧数。长时间录音时用它判断消费端是否拖后腿。
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 设备掉了（拔麦克风、切默认设备）之后取一次原因，交给界面重建。
    pub fn take_error(&self) -> Option<String> {
        self.errors.lock().ok().and_then(|mut slot| slot.take())
    }

    /// 暂停采集。已经进缓冲的样本仍可读出来。
    pub fn pause(&self) -> anyhow::Result<()> {
        self.stream.pause().context("暂停录音流失败")
    }

    /// 恢复采集。
    pub fn resume(&self) -> anyhow::Result<()> {
        self.stream.play().context("恢复录音流失败")
    }
}

/// 打开系统默认输入设备。
pub fn open() -> anyhow::Result<InputProducer> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .context("系统里没有可用的音频输入设备")?;
    open_device(device)
}

/// 按名字打开输入设备（名字来自 [`devices`]）。
pub fn open_named(name: &str) -> anyhow::Result<InputProducer> {
    let host = cpal::default_host();
    let device = host
        .input_devices()
        .context("枚举输入设备失败")?
        .find(|device| device.to_string() == name)
        .with_context(|| format!("找不到输入设备「{name}」"))?;
    open_device(device)
}

fn open_device(device: cpal::Device) -> anyhow::Result<InputProducer> {
    let device_name = device.to_string();
    let supported = device
        .default_input_config()
        .with_context(|| format!("输入设备 {device_name} 没有可用的录音配置"))?;
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let rate = config.sample_rate;
    let channels = config.channels;

    // 缓冲固定按 2 声道算，与对外交付的格式一致。
    let capacity = (rate as f32 * 2.0 * BUFFER_SECONDS) as usize;
    let ring = Arc::new(HeapRb::<f32>::new(capacity.max(2)));
    // 与输出端一样用非 caching 的 `Prod`/`Cons`：录音线程要立刻看见设备写进来的样本。
    let producer = ringbuf::Prod::new(ring.clone());
    let consumer = ringbuf::Cons::new(ring);
    let errors = Arc::new(Mutex::new(None));
    let dropped = Arc::new(AtomicU64::new(0));

    let stream = match sample_format {
        cpal::SampleFormat::F32 => {
            build::<f32>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::F64 => {
            build::<f64>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::I16 => {
            build::<i16>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::U16 => {
            build::<u16>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::I32 => {
            build::<i32>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::U32 => {
            build::<u32>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::I64 => {
            build::<i64>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::U64 => {
            build::<u64>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::I8 => {
            build::<i8>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::U8 => {
            build::<u8>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::I24 => {
            build::<cpal::I24>(&device, config, producer, dropped.clone(), errors.clone())
        }
        cpal::SampleFormat::U24 => {
            build::<cpal::U24>(&device, config, producer, dropped.clone(), errors.clone())
        }
        other => bail!("这个录音设备的采样格式还不支持：{other:?}"),
    }?;

    stream.play().context("启动录音流失败")?;

    Ok(InputProducer {
        stream,
        config: InputConfig {
            device: device_name,
            rate,
            channels,
            sample_format: format!("{sample_format:?}"),
        },
        consumer,
        errors,
        dropped,
    })
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut producer: ringbuf::Prod<Arc<HeapRb<f32>>>,
    dropped: Arc<AtomicU64>,
    errors: Arc<Mutex<Option<String>>>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let in_channels = config.channels as usize;
    let mut scratch = [0f32; SCRATCH_FRAMES * 2];

    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let frames = data.len() / in_channels.max(1);
                if frames == 0 {
                    return;
                }
                // 设备一次给的帧数可能比栈缓冲大，分几段推，始终不分配。
                let mut done = 0;
                while done < frames {
                    let take = (frames - done).min(SCRATCH_FRAMES);
                    let from = done * in_channels;
                    let to = (done + take) * in_channels;
                    interleave_stereo(&data[from..to], in_channels, &mut scratch[..take * 2]);
                    let written = producer.push_slice(&scratch[..take * 2]);
                    if written < take * 2 {
                        // 缓冲满：消费端没跟上。丢掉尾部，别阻塞设备回调。
                        dropped.fetch_add(((take * 2 - written) / 2) as u64, Ordering::Relaxed);
                    }
                    done += take;
                }
            },
            move |error| {
                // 流错误回调不是实时音频回调，可以用互斥量把原因留给界面。
                eprintln!("[input] 音频流错误: {error}");
                if let Ok(mut slot) = errors.lock() {
                    *slot = Some(error.to_string());
                }
            },
            None,
        )
        .context("创建录音流失败")?;

    Ok(stream)
}

/// 把设备格式的样本映射成 2 声道交错 f32。
///
/// 单声道复制到左右；多声道只取前两路；末尾不足一帧的样本直接忽略。
fn interleave_stereo<T>(data: &[T], channels: usize, out: &mut [f32])
where
    T: Copy,
    f32: FromSample<T>,
{
    let channels = channels.max(1);
    let frames = data.len() / channels;
    for frame in 0..frames {
        let base = frame * channels;
        let left = f32::from_sample(data[base]);
        let right = if channels == 1 {
            left
        } else {
            f32::from_sample(data[base + 1])
        };
        out[frame * 2] = left;
        out[frame * 2 + 1] = right;
    }
}

/// 当前系统默认输入设备名。和输出端一样，用来发现「默认设备换了」。
pub fn default_device_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .map(|device| device.to_string())
}

/// 列出可用输入设备（UI 里做设备选择时用）。
pub fn devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|iter| iter.map(|device| device.to_string()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_is_duplicated_to_both_channels() {
        let mut out = [0.0; 6];
        interleave_stereo(&[0.1f32, 0.2, 0.3], 1, &mut out);
        assert_eq!(out, [0.1, 0.1, 0.2, 0.2, 0.3, 0.3]);
    }

    #[test]
    fn stereo_is_passed_through() {
        let mut out = [0.0; 4];
        interleave_stereo(&[1.0f32, -1.0, 0.5, -0.5], 2, &mut out);
        assert_eq!(out, [1.0, -1.0, 0.5, -0.5]);
    }

    #[test]
    fn extra_channels_are_dropped() {
        let mut out = [0.0; 4];
        interleave_stereo(&[1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0], 4, &mut out);
        assert_eq!(out, [1.0, 2.0, 5.0, 6.0], "只取前两路，其余丢掉");
    }

    #[test]
    fn a_partial_frame_is_ignored() {
        let mut out = [0.0; 4];
        interleave_stereo(&[0.5f32, 0.25, 0.75], 2, &mut out);
        assert_eq!(&out[..2], &[0.5, 0.25]);
        assert_eq!(&out[2..], &[0.0, 0.0], "不足一帧的尾部不该写出");
    }
}
