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
//! 按职责拆成四块：
//!
//! * [`core`] —— 与设备无关的渲染（取样、淡化、时钟、响度、效果链）；
//! * [`shared`] —— cpal 共享模式后端，跟随系统混音器；
//! * [`exclusive`] —— 独占模式后端（Windows 的 WASAPI），失败一律回退共享；
//! * 本文件 —— [`OutputMode`]、[`open_with`] 与设备枚举。

use std::sync::Arc;

use cpal::traits::HostTrait as _;
use ringbuf::HeapRb;

use crate::state::Shared;

mod core;
mod exclusive;
mod shared;

pub type OutputProducer = ringbuf::Prod<Arc<HeapRb<f32>>>;
pub(super) type OutputConsumer = ringbuf::Cons<Arc<HeapRb<f32>>>;

/// 输出模式。**独占是可选模式，不是默认**：默认仍走系统混音器，
/// 因为独占会把设备从别的程序手里抢走（`docs/adr/0010`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputMode {
    /// 共享：跟随系统混音器，别的程序也能同时出声。
    #[default]
    Shared,
    /// 独占：直连设备，绕开系统混音器的那层缓冲。
    Exclusive,
}

impl OutputMode {
    /// 界面与诊断面板上显示的说法。
    pub fn label(self) -> &'static str {
        match self {
            Self::Shared => "共享（跟随系统混音）",
            Self::Exclusive => "独占（直连设备，绕开系统混音）",
        }
    }

    /// 设置文件里的写法。认不出来的值按共享处理 —— 旧版本写的 `"1"` 之类
    /// 不该让程序开不了声。
    pub fn from_setting(text: &str) -> Self {
        match text {
            "exclusive" => Self::Exclusive,
            _ => Self::Shared,
        }
    }

    pub fn to_setting(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Exclusive => "exclusive",
        }
    }
}

/// 常驻的输出流。**引擎必须一直持有它**：drop 即停声、独占时还会把设备放掉。
pub enum OutputStream {
    Shared(cpal::Stream),
    #[cfg(windows)]
    Exclusive(exclusive::ExclusiveStream),
}

/// 实际打开的设备参数，UI 上会显示。
#[derive(Clone, Debug)]
pub struct OutputConfig {
    pub device: String,
    pub rate: u32,
    pub channels: u16,
    pub sample_format: String,
    /// 实际用的是哪种模式（请求独占但失败时这里是共享）。
    pub mode: OutputMode,
    /// 请求独占却没成的原因，界面与诊断面板照实显示。
    pub note: Option<String>,
    /// 设备缓冲时长（毫秒）。独占时由驱动决定 —— 同一段代码在不同声卡上差别很大，
    /// 所以如实记下来，诊断面板据此判断「到底是哪一环让延迟变高」。
    pub buffer_ms: Option<u32>,
    /// 独占下是事件驱动还是轮询（有些驱动不支持事件驱动）。共享模式为 `None`。
    pub event_driven: Option<bool>,
}

/// 打开默认输出设备（共享模式）。等价于 [`open_with`] 传 `OutputMode::Shared`。
pub fn open(shared: &Arc<Shared>) -> anyhow::Result<(OutputStream, OutputConfig, OutputProducer)> {
    open_with(shared, OutputMode::Shared)
}

/// 按模式打开默认输出设备。
///
/// 独占失败（被占用、不支持 32 位浮点双声道、平台还没接后端）时**自动回退共享**，
/// 把原因写进 [`OutputConfig::note`]：宁可慢一点也别没声音。
pub fn open_with(
    shared: &Arc<Shared>,
    mode: OutputMode,
) -> anyhow::Result<(OutputStream, OutputConfig, OutputProducer)> {
    if mode == OutputMode::Exclusive {
        if let Some(reason) = exclusive_blocked() {
            return open_shared(shared, Some(fallback_note(reason)));
        }
        #[cfg(windows)]
        {
            let device = default_device_name().unwrap_or_else(|| "默认设备".to_string());
            match exclusive::open(shared) {
                Ok((stream, opened, producer)) => {
                    let config = OutputConfig {
                        device,
                        rate: opened.rate,
                        channels: opened.channels,
                        sample_format: opened.sample_format,
                        mode: OutputMode::Exclusive,
                        note: None,
                        buffer_ms: Some(opened.buffer_ms),
                        event_driven: Some(opened.event_driven),
                    };
                    return Ok((OutputStream::Exclusive(stream), config, producer));
                }
                Err(reason) => return open_shared(shared, Some(fallback_note(&reason))),
            }
        }
        #[cfg(not(windows))]
        unreachable!("exclusive_blocked 在非 Windows 上一定返回原因");
    }
    open_shared(shared, None)
}

fn open_shared(
    shared: &Arc<Shared>,
    note: Option<String>,
) -> anyhow::Result<(OutputStream, OutputConfig, OutputProducer)> {
    let (stream, mut config, producer) = shared::open(shared)?;
    config.mode = OutputMode::Shared;
    config.note = note;
    Ok((OutputStream::Shared(stream), config, producer))
}

/// 这个平台能不能试独占；能试返回 `None`，不能试返回原因。
fn exclusive_blocked() -> Option<&'static str> {
    #[cfg(windows)]
    {
        None
    }
    #[cfg(not(windows))]
    {
        Some(exclusive::UNSUPPORTED)
    }
}

/// 请求独占却回退共享时给用户看的一句话。
fn fallback_note(reason: &str) -> String {
    format!("独占输出没打开（{reason}），已回退共享模式")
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
    fn mode_round_trips_through_the_setting_text() {
        for mode in [OutputMode::Shared, OutputMode::Exclusive] {
            assert_eq!(OutputMode::from_setting(mode.to_setting()), mode);
        }
        // 旧设置、手改的设置都按共享处理，不能让程序开不了声。
        for text in ["", "0", "1", "shared ", "Exclusive"] {
            assert_eq!(OutputMode::from_setting(text), OutputMode::Shared, "{text}");
        }
    }

    #[test]
    fn exclusive_is_available_only_where_a_backend_exists() {
        #[cfg(windows)]
        assert!(exclusive_blocked().is_none(), "Windows 已接 WASAPI 独占");
        #[cfg(not(windows))]
        {
            let reason = exclusive_blocked().expect("非 Windows 应给出原因");
            assert!(reason.contains("独占"), "{reason}");
        }
    }

    #[test]
    fn fallback_note_says_what_happened_and_where_it_went() {
        let note = fallback_note("设备被别的程序占用");
        assert!(note.contains("设备被别的程序占用"), "{note}");
        assert!(note.contains("共享"), "{note}");
    }

    #[test]
    fn mode_labels_are_distinguishable() {
        assert_ne!(OutputMode::Shared.label(), OutputMode::Exclusive.label());
        assert!(OutputMode::Exclusive.label().contains("独占"));
    }
}
