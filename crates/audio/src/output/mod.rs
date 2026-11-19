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
//!
//! 按职责拆成三块：
//!
//! * [`core`] —— 与设备无关的渲染（取样、淡化、时钟、响度、效果链）；
//! * [`shared`] —— cpal 共享模式后端，负责设备格式转换；
//! * 本文件 —— 对外的 [`open`] 与设备枚举。

use std::sync::Arc;

use cpal::traits::HostTrait as _;
use ringbuf::HeapRb;

use crate::state::Shared;

mod core;
mod shared;

pub type OutputProducer = ringbuf::Prod<Arc<HeapRb<f32>>>;
pub(super) type OutputConsumer = ringbuf::Cons<Arc<HeapRb<f32>>>;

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
    shared::open(shared)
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
