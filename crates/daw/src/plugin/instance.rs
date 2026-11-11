//! 一个插件槽在运行期的实例：只活在混音线程，按块处理立体声 f32。
//!
//! CLAP 用的是「每个通道一块连续内存」的平面缓冲，而工程里统一是 2 声道交错
//! `f32`（`AGENTS.md` 的硬约束），所以每块要拆一次、合一次。四份通道缓冲、
//! 端口表、事件缓冲都在 [`PluginRunner::open`] 里一次分配好，`process_block`
//! 里只 `clear` / 改切片长度，不向系统要内存。
//!
//! 宿主回调先用 `()`（clack-host 自带的空实现）：v1 不给插件提供 GUI、定时器、
//! 参数手势这些扩展。插件实例与它的音频处理器都留在同一个线程上创建、调用、
//! 销毁，避开 `!Send` 的约束，也不碰 cpal 回调。

use std::ffi::CString;
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use clack_extensions::latency::PluginLatency;
use clack_extensions::state::PluginState;
use clack_host::prelude::*;

use crate::project::MAX_PLUGIN_STATE_BYTES;

/// 宿主标识。CLAP 要求实例化时交给插件，插件据此决定要不要启用某些特性。
const HOST_NAME: &str = "声波";
const HOST_VENDOR: &str = "ngy";
const HOST_URL: &str = "https://example.invalid/ngy-audio-player";
const HOST_VERSION: &str = "0.1";

pub struct PluginRunner {
    /// 必须和 `processor` 一起活到实例销毁：clack-host 在 `Drop` 里不会替我们
    /// 反激活，少了这一步插件的资源会泄漏。
    instance: PluginInstance<()>,
    processor: Option<PluginAudioProcessor<()>>,
    input_ports: AudioPorts,
    output_ports: AudioPorts,
    input_events: EventBuffer,
    output_events: EventBuffer,
    /// 四份平面通道缓冲。`block_frames` 是容量上限，实际每块只用前 `frames` 帧。
    left_in: Vec<f32>,
    right_in: Vec<f32>,
    left_out: Vec<f32>,
    right_out: Vec<f32>,
    block_frames: usize,
    /// 插件实现的可选扩展。`None` 表示插件不支持，状态块就当没有、延迟就当 0。
    state_ext: Option<PluginState>,
    latency_ext: Option<PluginLatency>,
}

impl PluginRunner {
    /// 打开动态库里的一个插件并激活它。失败一律返回中文原因，上层据此旁通并提示。
    ///
    /// 整段包 `catch_unwind`：插件在 `create` / `activate` 里 panic 不该带崩宿主。
    /// 段错误仍兜不住（ADR 0009 已写明进程内宿主的边界）。
    pub fn open(path: &Path, id: &str, rate: u32, block_frames: usize) -> Result<Self, String> {
        Self::open_with_state(path, id, rate, block_frames, None)
    }

    /// 打开插件并把工程里存的状态块灌回去。
    ///
    /// 状态必须在 `activate` **之前**载入：CLAP 允许插件在激活时按状态重新分配
    /// 内部缓冲，先激活再灌会留下一份旧配置的尾音。
    pub fn open_with_state(
        path: &Path,
        id: &str,
        rate: u32,
        block_frames: usize,
        state: Option<&str>,
    ) -> Result<Self, String> {
        let display = path.display().to_string();
        let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<Self, String> {
            let entry = unsafe { PluginEntry::load(path) }
                .map_err(|error| format!("{display}：打不开插件（{error}）"))?;
            Self::from_entry(entry, id, rate, block_frames, state)
        }));
        match outcome {
            Ok(result) => result,
            Err(_) => Err(format!("{display}：插件「{id}」初始化时崩溃，已旁通")),
        }
    }

    /// 从一份已加载的 entry 建实例。
    ///
    /// 与 `open` 分开是为了测试能用 `clack-plugin` 静态造一个插件，不必在测试里
    /// 真的编译出一个动态库；生产路径仍然只走 `open`。
    pub(crate) fn from_entry(
        entry: PluginEntry,
        id: &str,
        rate: u32,
        block_frames: usize,
        state: Option<&str>,
    ) -> Result<Self, String> {
        let plugin_id =
            CString::new(id).map_err(|_| format!("插件「{id}」的 id 含非法字符，无法加载"))?;
        let host = HostInfo::new(HOST_NAME, HOST_VENDOR, HOST_URL, HOST_VERSION)
            .map_err(|error| format!("宿主信息不合法（{error}）"))?;
        let mut instance = PluginInstance::<()>::new(|_| (), |_| (), &entry, &plugin_id, &host)
            .map_err(|error| format!("创建插件「{id}」失败（{error}）"))?;
        // 扩展是插件自己声明的，宿主只需查一次；都是 Copy 的轻量指针封装。
        let (state_ext, latency_ext) = {
            let shared = instance.plugin_shared_handle();
            (
                shared.get_extension::<PluginState>(),
                shared.get_extension::<PluginLatency>(),
            )
        };
        if let (Some(ext), Some(encoded)) = (state_ext, state) {
            let bytes = decode_state(encoded)?;
            if !bytes.is_empty() {
                let mut reader = Cursor::new(bytes);
                ext.load(&instance.plugin_handle(), &mut reader)
                    .map_err(|error| format!("恢复插件「{id}」的状态失败（{error}）"))?;
            }
        }
        let configuration = PluginAudioConfiguration {
            sample_rate: f64::from(rate),
            min_frames_count: 1,
            max_frames_count: block_frames as u32,
        };
        let stopped = instance
            .activate(|_, _| (), configuration)
            .map_err(|error| format!("激活插件「{id}」失败（{error}）"))?;
        let mut processor: PluginAudioProcessor<()> = stopped.into();
        processor
            .start_processing()
            .map_err(|error| format!("启动插件「{id}」失败（{error}）"))?;
        Ok(Self {
            instance,
            processor: Some(processor),
            input_ports: AudioPorts::with_capacity(2, 1),
            output_ports: AudioPorts::with_capacity(2, 1),
            input_events: EventBuffer::new(),
            output_events: EventBuffer::new(),
            left_in: vec![0.0; block_frames],
            right_in: vec![0.0; block_frames],
            left_out: vec![0.0; block_frames],
            right_out: vec![0.0; block_frames],
            block_frames,
            state_ext,
            latency_ext,
        })
    }

    /// 插件自报的处理延迟（帧）。没实现 latency 扩展就是 0，不用猜。
    ///
    /// 这个值要写进工程的 `EffectSlot::latency_frames`，混音器做 PDC 时读的是
    /// 工程里的那一份；运行时自己改 `latency_frames` 会让两条路径对不上。
    pub fn latency_frames(&mut self) -> u32 {
        let ext = self.latency_ext;
        match ext {
            Some(ext) => ext.get(&self.instance.plugin_handle()),
            None => 0,
        }
    }

    /// 导出插件状态块（base64）。插件没有 state 扩展、或状态为空时返回 `None`。
    ///
    /// 存盘时才调，不在 `process_block` 的热路径上。超过 2 MB 直接拒绝：
    /// 那种块进 JSON 会让每次存盘都卡住，宁可不存也要保住工程可写。
    pub fn save_state(&mut self) -> Result<Option<String>, String> {
        let Some(ext) = self.state_ext else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        ext.save(&self.instance.plugin_handle(), &mut bytes)
            .map_err(|error| format!("保存插件状态失败（{error}）"))?;
        if bytes.is_empty() {
            return Ok(None);
        }
        if bytes.len() > MAX_PLUGIN_STATE_BYTES {
            return Err(format!(
                "插件状态块 {} 字节，超过 {} MB 的上限",
                bytes.len(),
                MAX_PLUGIN_STATE_BYTES / 1024 / 1024
            ));
        }
        Ok(Some(STANDARD.encode(bytes)))
    }

    /// 处理一整块交错立体声。`frames` 超过构造时的块长就直接报错：
    /// 混音器固定按 `BLOCK_FRAMES` 走，变长说明调用方改坏了。
    pub fn process_block(&mut self, out: &mut [f32]) -> Result<(), String> {
        let frames = out.len() / 2;
        if frames > self.block_frames {
            return Err(format!(
                "插件块长 {frames} 超过预分配的 {} 帧",
                self.block_frames
            ));
        }
        deinterleave(
            out,
            &mut self.left_in[..frames],
            &mut self.right_in[..frames],
        );
        self.left_out[..frames].fill(0.0);
        self.right_out[..frames].fill(0.0);
        self.output_events.clear();

        let inputs = [
            InputChannel {
                buffer: &mut self.left_in[..frames],
                is_constant: false,
            },
            InputChannel {
                buffer: &mut self.right_in[..frames],
                is_constant: false,
            },
        ];
        let outputs = [&mut self.left_out[..frames], &mut self.right_out[..frames]];
        let input_audio = self.input_ports.with_input_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_input_only(inputs),
        }]);
        let mut output_audio = self.output_ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(outputs),
        }]);
        let processor = self
            .processor
            .as_mut()
            .ok_or("插件已经停用，不能再处理音频")?;
        let started = processor
            .as_started_mut()
            .map_err(|error| format!("插件没有在播放状态：{error}"))?;
        started
            .process(
                &input_audio,
                &mut output_audio,
                &InputEvents::from_buffer(&self.input_events),
                &mut OutputEvents::from_buffer(&mut self.output_events),
                None,
                None,
            )
            .map_err(|error| format!("插件处理这一块失败：{error}"))?;
        interleave(out, &self.left_out[..frames], &self.right_out[..frames]);
        Ok(())
    }

    /// seek / 换 take 之后清掉插件内部的历史（包络、混响尾音）。
    pub fn reset(&mut self) {
        if let Some(processor) = self.processor.as_mut() {
            processor.reset();
        }
    }
}

impl Drop for PluginRunner {
    fn drop(&mut self) {
        // 先停处理、再反激活，最后 `PluginInstance` 自己析构；顺序反了会泄漏
        // 插件分配的资源。这两步允许分配，但只在建 / 拆混音器时发生。
        if let Some(processor) = self.processor.take() {
            let stopped = processor.into_stopped();
            self.instance.deactivate(stopped);
        }
    }
}

/// 把工程里的 base64 状态块解回二进制。手改 JSON 写坏了要给中文原因。
fn decode_state(encoded: &str) -> Result<Vec<u8>, String> {
    if encoded.len() > MAX_PLUGIN_STATE_BYTES / 3 * 4 + 4 {
        return Err(format!(
            "插件状态块超过 {} MB 的上限",
            MAX_PLUGIN_STATE_BYTES / 1024 / 1024
        ));
    }
    STANDARD
        .decode(encoded)
        .map_err(|error| format!("插件状态块不是合法 base64：{error}"))
}

/// 交错 `LRLR…` → 左右两路平面缓冲。
pub(crate) fn deinterleave(out: &[f32], left: &mut [f32], right: &mut [f32]) {
    for (index, pair) in out.chunks_exact(2).enumerate() {
        left[index] = pair[0];
        right[index] = pair[1];
    }
}

/// 左右两路平面缓冲 → 交错 `LRLR…`。
pub(crate) fn interleave(out: &mut [f32], left: &[f32], right: &[f32]) {
    for (index, pair) in out.chunks_exact_mut(2).enumerate() {
        pair[0] = left[index];
        pair[1] = right[index];
    }
}
