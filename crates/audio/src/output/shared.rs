//! 共享模式后端：cpal 打开系统默认设备，跟随系统混音器。
//!
//! 这里只做三件事：枚举设备、按设备默认格式开流、把 `RenderCore` 产出的
//! 交错立体声 f32 写成设备采样格式。取样与混音全在 `core` 里。

use std::sync::Arc;

use anyhow::{Context, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait as _};
use cpal::{FromSample, SizedSample};
use ringbuf::HeapRb;

use crate::state::Shared;

use super::core::RenderCore;
use super::{OutputConfig, OutputConsumer, OutputMode, OutputProducer};

/// 环形缓冲能存多少秒。2 秒足够吸收解码抖动，又不会让 seek 之后拖太久。
const BUFFER_SECONDS: f32 = 2.0;

/// 打开默认输出设备，返回常驻的 stream、实际参数、以及给解码线程的写入端。
pub(super) fn open(
    shared: &Arc<Shared>,
) -> anyhow::Result<(cpal::Stream, OutputConfig, OutputProducer)> {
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
            mode: OutputMode::Shared,
            note: None,
            buffer_ms: None,
            event_driven: None,
        },
        producer,
    ))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: Arc<Shared>,
    consumer: OutputConsumer,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32> + 'static,
{
    let sample_rate = config.sample_rate;
    let out_channels = config.channels as usize;
    let mut core = RenderCore::new(shared.clone(), consumer, sample_rate);
    let error_shared = shared.clone();

    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / out_channels.max(1);
                if frames == 0 {
                    return;
                }
                let block = core.render(frames);
                for frame in 0..frames {
                    let base = frame * out_channels;
                    let (left, right) = (block[frame * 2], block[frame * 2 + 1]);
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
