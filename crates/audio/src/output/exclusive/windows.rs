//! WASAPI 独占（`AUDCLNT_SHAREMODE_EXCLUSIVE`）。
//!
//! 独占意味着「本程序直连设备，系统混音器不再插手」。四条约定不能破：
//!
//! * 取样 / 淡化 / 时钟全在 `RenderCore` 里，这里只把样本拷进设备缓冲；
//! * 开流失败一律如实交回调用方去回退共享，不在这里重试、也不抢设备；
//! * 设备在 `Drop` 时释放（停流、关事件、反初始化 COM），否则别的程序再也抢不回来；
//! * 驱动脾气差得很远：格式、缓冲时长、事件驱动都得逐档试，试到哪个算哪个，
//!   并把**实际**用的那一档报给界面（诊断面板要能看出「这台机器是 80 ms 缓冲」）。
//!
//! COM 接口不是 `Send`，所以整套 WASAPI 对象都在输出线程里建、用、毁，
//! 外面只拿到停止位与线程句柄。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use ringbuf::HeapRb;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL, AUDCLNT_E_BUFFER_SIZE_ERROR,
    AUDCLNT_E_INVALID_DEVICE_PERIOD, AUDCLNT_SHAREMODE_EXCLUSIVE,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eConsole,
    eRender,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::GUID;

use crate::state::Shared;

use super::super::core::RenderCore;
use super::super::{OutputConsumer, OutputProducer};
use super::ExclusiveConfig;

/// 工程内部就是双声道，独占也只开两路。
const CHANNELS: u16 = 2;
/// 环形缓冲能存多少秒，与共享模式一致。
const BUFFER_SECONDS: f32 = 2.0;
/// 100 纳秒为单位。WASAPI 的时间参数都吃这个。
const REFTIMES_PER_MILLISEC: i64 = 10_000;
/// 开流握手的最长等待。超时按失败处理并回退共享。
const READY_TIMEOUT_SECS: u64 = 5;
/// 轮询模式下的填充间隔上限：再长就跟不上设备，再短就是白烧 CPU。
const POLL_MAX_MS: u32 = 20;

/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`：windows crate 没导出，按规范写死。
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);
/// `KSDATAFORMAT_SUBTYPE_PCM`。
const SUBTYPE_PCM: GUID = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);

/// 设备肯接受的样本格式。驱动差别很大：不少板载 / USB 声卡在独占模式下只收 16 位整数。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleFmt {
    F32,
    I16,
}

impl SampleFmt {
    fn bits(self) -> u16 {
        match self {
            Self::F32 => 32,
            Self::I16 => 16,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::F32 => "F32",
            Self::I16 => "I16",
        }
    }
}

/// 协商结果：设备率 + 样本格式。
#[derive(Clone, Copy)]
struct Negotiated {
    rate: u32,
    sample: SampleFmt,
}

/// 开流成功之后，线程怎么等下一次数据。
#[derive(Clone, Copy)]
enum Drive {
    /// 事件驱动：设备准备好了就抬一次事件，延迟最低。
    Events(HANDLE),
    /// 轮询：有些驱动根本不支持事件驱动（会报 `AUDCLNT_E_BUFFER_SIZE_ERROR`），
    /// 只能自己按缓冲时长的几分之一去填。
    Polling,
}

/// 常驻的独占输出流。drop 即停声并释放设备。
pub struct ExclusiveStream {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for ExclusiveStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            // 线程最多再等一个事件超时就会退出；join 保证设备真的放掉了。
            let _ = worker.join();
        }
    }
}

/// 打开独占输出。返回设备参数与环形缓冲写入端，失败时给中文原因。
pub(super) fn open(
    shared: &Arc<Shared>,
) -> Result<(ExclusiveStream, ExclusiveConfig, OutputProducer), String> {
    let (ready_tx, ready_rx) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_shared = shared.clone();
    let worker_stop = stop.clone();
    let worker = std::thread::Builder::new()
        .name("audio-exclusive".into())
        .spawn(move || run(worker_shared, worker_stop, ready_tx))
        .map_err(|error| format!("启动独占输出线程失败：{error}"))?;

    match ready_rx.recv_timeout(std::time::Duration::from_secs(READY_TIMEOUT_SECS)) {
        Ok(Ok((config, producer))) => Ok((
            ExclusiveStream {
                stop,
                worker: Some(worker),
            },
            config,
            producer,
        )),
        Ok(Err(reason)) => {
            let _ = worker.join();
            Err(reason)
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            let _ = worker.join();
            Err(format!(
                "独占输出线程 {READY_TIMEOUT_SECS} 秒内没有就绪（设备可能被占住）"
            ))
        }
    }
}

/// 输出线程：建 COM 对象 → 开流 → 循环填数据，退出时按反序释放。
fn run(
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    ready: Sender<Result<(ExclusiveConfig, OutputProducer), String>>,
) {
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if init.is_err() {
        let _ = ready.send(Err(format!("COM 初始化失败：{init:?}")));
        return;
    }
    // 开流失败已经把原因发回去了；只有「流起来之后才出的错」才报给界面去恢复。
    if let Err(reason) = stream_loop(&shared, &stop, &ready) {
        shared.report_output_error(reason);
    }
    unsafe { CoUninitialize() };
}

/// 握手失败时把原因交给等待方，同时作为返回值带出来。
fn fail(
    ready: &Sender<Result<(ExclusiveConfig, OutputProducer), String>>,
    reason: String,
) -> String {
    let _ = ready.send(Err(reason.clone()));
    reason
}

fn stream_loop(
    shared: &Arc<Shared>,
    stop: &Arc<AtomicBool>,
    ready: &Sender<Result<(ExclusiveConfig, OutputProducer), String>>,
) -> Result<(), String> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|error| fail(ready, format!("拿不到音频设备枚举器：{error}")))?;
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(|error| fail(ready, format!("没有可用的默认输出设备：{error}")))?;
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|error| fail(ready, format!("设备的 WASAPI 客户端打不开：{error}")))?;

    let (negotiated, events) = open_stream(&client).map_err(|reason| fail(ready, reason))?;

    let buffer_frames = unsafe { client.GetBufferSize() }
        .map_err(|error| fail(ready, format!("读不到独占缓冲大小：{error}")))?;
    let render: IAudioRenderClient = match unsafe { client.GetService() } {
        Ok(render) => render,
        Err(error) => {
            if let Drive::Events(event) = events {
                let _ = unsafe { CloseHandle(event) };
            }
            return Err(fail(ready, format!("取不到渲染接口：{error}")));
        }
    };

    let capacity = (negotiated.rate as f32 * CHANNELS as f32 * BUFFER_SECONDS) as usize;
    let ring = Arc::new(HeapRb::<f32>::new(capacity));
    let producer = ringbuf::Prod::new(ring.clone());
    let consumer: OutputConsumer = ringbuf::Cons::new(ring);
    let mut core = RenderCore::new(shared.clone(), consumer, negotiated.rate);

    if let Err(error) = unsafe { client.Start() } {
        if let Drive::Events(event) = events {
            let _ = unsafe { CloseHandle(event) };
        }
        return Err(fail(ready, format!("启动独占输出流失败：{error}")));
    }
    let buffer_ms = (u64::from(buffer_frames) * 1000 / u64::from(negotiated.rate.max(1))) as u32;
    let config = ExclusiveConfig {
        rate: negotiated.rate,
        channels: CHANNELS,
        sample_format: negotiated.sample.label().to_string(),
        buffer_ms,
        event_driven: matches!(events, Drive::Events(_)),
    };
    if ready.send(Ok((config, producer))).is_err() {
        // 调用方已经放弃，别再空转设备。
        if let Drive::Events(event) = events {
            let _ = unsafe { CloseHandle(event) };
        }
        let _ = unsafe { client.Stop() };
        return Ok(());
    }

    let outcome = pump(
        &client,
        &render,
        events,
        buffer_frames,
        buffer_ms,
        negotiated,
        &mut core,
        stop,
    );

    if let Drive::Events(event) = events {
        let _ = unsafe { CloseHandle(event) };
    }
    let _ = unsafe { client.Stop() };
    outcome
}

/// 逐档试「格式 × 缓冲时长 × 是否事件驱动」，成功时返回协商结果与等待方式。
///
/// 驱动差异是这一块的常态：本仓库开发机上 f32 直接被拒、事件驱动也直接被拒，
/// 只有 i16 + 轮询能开。所以这里不预设「正确配置」，只按偏好顺序试。
fn open_stream(client: &IAudioClient) -> Result<(Negotiated, Drive), String> {
    let mix_rate = mix_rate(client)?;
    let mut rates = vec![mix_rate, 48_000, 44_100];
    rates.retain(|rate| *rate > 0);
    rates.dedup();

    let (mut default_period, mut min_period) = (0i64, 0i64);
    unsafe {
        client
            .GetDevicePeriod(Some(&mut default_period), Some(&mut min_period))
            .ok()
    };
    let mut durations = vec![0i64];
    for period in [min_period, default_period] {
        if period > 0 && !durations.contains(&period) {
            durations.push(period);
        }
    }

    let mut notes: Vec<String> = Vec::new();
    for rate in rates {
        for sample in [SampleFmt::F32, SampleFmt::I16] {
            let negotiated = Negotiated { rate, sample };
            if !accepts(client, negotiated) {
                notes.push(format!("{rate} Hz {}", sample.label()));
                continue;
            }
            let format = wave_format(negotiated);
            // 整个结构体取地址；单独取 `&format.Format` 是对 packed 字段取引用，编译器会拒绝。
            let format_ptr = &format as *const WAVEFORMATEXTENSIBLE as *const WAVEFORMATEX;
            for event_driven in [true, false] {
                for duration in &durations {
                    match initialize(client, format_ptr, event_driven, *duration) {
                        Ok(()) => {
                            let drive = if event_driven {
                                Drive::Events(events(client)?)
                            } else {
                                Drive::Polling
                            };
                            return Ok((negotiated, drive));
                        }
                        Err(error) if retryable(error.code()) => notes.push(format!(
                            "{rate} Hz {} · {} ms · {}：{error}",
                            sample.label(),
                            duration / REFTIMES_PER_MILLISEC,
                            if event_driven { "事件" } else { "轮询" }
                        )),
                        Err(error) => {
                            return Err(format!("以独占模式初始化设备失败：{error}"));
                        }
                    }
                }
            }
        }
    }
    Err(format!(
        "设备的独占模式不接受这些组合（设备率 {} Hz）：{}",
        mix_rate,
        notes.join(" / ")
    ))
}

/// 这些错误说明「这一档不合适」，换一档还有机会；其余（占用、格式错）换也没用。
fn retryable(code: windows::core::HRESULT) -> bool {
    code == AUDCLNT_E_BUFFER_SIZE_ERROR
        || code == AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL
        || code == AUDCLNT_E_INVALID_DEVICE_PERIOD
}

fn initialize(
    client: &IAudioClient,
    format: *const WAVEFORMATEX,
    event_driven: bool,
    duration: i64,
) -> Result<(), windows::core::Error> {
    let flags = if event_driven {
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK
    } else {
        0
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            flags,
            duration,
            0,
            format,
            None,
        )
    }
}

/// 事件句柄要在 `Start` 之前绑上，否则设备不会抬事件。
fn events(client: &IAudioClient) -> Result<HANDLE, String> {
    let event = unsafe { CreateEventW(None, false, false, None) }
        .map_err(|error| format!("创建输出事件失败：{error}"))?;
    if let Err(error) = unsafe { client.SetEventHandle(event) } {
        let _ = unsafe { CloseHandle(event) };
        return Err(format!("绑定输出事件失败：{error}"));
    }
    Ok(event)
}

/// 事件循环：设备每要一次数据就填满它空出来的那段。
#[allow(clippy::too_many_arguments)]
fn pump(
    client: &IAudioClient,
    render: &IAudioRenderClient,
    drive: Drive,
    buffer_frames: u32,
    buffer_ms: u32,
    format: Negotiated,
    core: &mut RenderCore,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    // 轮询间隔取缓冲的四分之一：既不会把设备饿着，也不会空转。
    let poll_ms = (buffer_ms / 4).clamp(1, POLL_MAX_MS);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match drive {
            Drive::Events(event) => {
                let wait = unsafe { WaitForSingleObject(event, 200) };
                if wait == WAIT_TIMEOUT {
                    continue;
                }
                if wait != WAIT_OBJECT_0 {
                    return Err(format!("等待设备事件失败：{}", wait.0));
                }
            }
            Drive::Polling => {
                std::thread::sleep(std::time::Duration::from_millis(u64::from(poll_ms)))
            }
        }
        let padding = unsafe { client.GetCurrentPadding() }
            .map_err(|error| format!("读设备缓冲占用失败：{error}"))?;
        let available = buffer_frames.saturating_sub(padding);
        if available == 0 {
            continue;
        }
        let data = unsafe { render.GetBuffer(available) }
            .map_err(|error| format!("取设备缓冲失败：{error}"))?;
        let block = core.render(available as usize);
        unsafe { write_frames(format.sample, block, data) };
        unsafe { render.ReleaseBuffer(available, 0) }
            .map_err(|error| format!("交还设备缓冲失败：{error}"))?;
    }
}

/// 把交错立体声 f32 写成设备要的格式。
unsafe fn write_frames(sample: SampleFmt, block: &[f32], dest: *mut u8) {
    match sample {
        SampleFmt::F32 => unsafe {
            std::ptr::copy_nonoverlapping(block.as_ptr(), dest as *mut f32, block.len());
        },
        SampleFmt::I16 => {
            let dest = dest as *mut i16;
            for (index, value) in block.iter().enumerate() {
                let clamped = value.clamp(-1.0, 1.0);
                unsafe {
                    dest.add(index)
                        .write((clamped * f32::from(i16::MAX)).round() as i16);
                }
            }
        }
    }
}

fn mix_rate(client: &IAudioClient) -> Result<u32, String> {
    let format = unsafe { client.GetMixFormat() }
        .map_err(|error| format!("读不到设备的混音格式：{error}"))?;
    let rate = unsafe { (*format).nSamplesPerSec };
    unsafe { CoTaskMemFree(Some(format as *const core::ffi::c_void)) };
    Ok(rate)
}

fn accepts(client: &IAudioClient, format: Negotiated) -> bool {
    let wave = wave_format(format);
    let ptr = &wave as *const WAVEFORMATEXTENSIBLE as *const WAVEFORMATEX;
    // `is_ok()` 不认 S_FALSE —— 那表示「不支持，但有个近似格式」，对我们等于不支持。
    let result = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, ptr, None) };
    result == S_OK
}

fn wave_format(format: Negotiated) -> WAVEFORMATEXTENSIBLE {
    let bits = format.sample.bits();
    let block_align = CHANNELS * bits / 8;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: CHANNELS,
            nSamplesPerSec: format.rate,
            nAvgBytesPerSec: format.rate * u32::from(block_align),
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: bits,
        },
        dwChannelMask: 0x3,
        SubFormat: match format.sample {
            SampleFmt::F32 => SUBTYPE_IEEE_FLOAT,
            SampleFmt::I16 => SUBTYPE_PCM,
        },
    }
}
