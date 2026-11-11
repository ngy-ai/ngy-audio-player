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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use clack_extensions::latency::PluginLatency;
use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags, PluginParams};
use clack_extensions::state::{HostState, HostStateImpl, PluginState};
use clack_host::events::event_types::ParamValueEvent;
use clack_host::prelude::*;

use crate::project::{MAX_PLUGIN_PARAMS, MAX_PLUGIN_STATE_BYTES, PluginParam};

/// 宿主标识。CLAP 要求实例化时交给插件，插件据此决定要不要启用某些特性。
const HOST_NAME: &str = "声波";
const HOST_VENDOR: &str = "ngy";
const HOST_URL: &str = "https://example.invalid/ngy-audio-player";
const HOST_VERSION: &str = "0.1";

/// 宿主对插件的回调。v1 只声明 state 扩展，而且只为 `mark_dirty` 这一个回调。
///
/// 不用 clack-host 自带的 `()` 空实现，就是因为 `()` 什么都不声明：插件说
/// 「我的状态变了」时宿主收不到，存盘只能无差别地问所有插件要状态块。
struct AudioHost;

/// 跨线程共享的宿主数据：只有「状态脏了」这一位。
///
/// 放在共享数据里而不是主线程处理器上，是因为 `PluginRunner` 要能从混音线程读它。
struct AudioHostShared {
    dirty: Arc<AtomicBool>,
}

struct AudioHostMainThread<'a> {
    shared: &'a AudioHostShared,
}

impl HostHandlers for AudioHost {
    type Shared<'a> = AudioHostShared;
    type MainThread<'a> = AudioHostMainThread<'a>;
    type AudioProcessor<'a> = ();

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &Self::Shared<'_>) {
        builder.register::<HostState>();
    }
}

impl HostStateImpl for AudioHostMainThread<'_> {
    fn mark_dirty(&self) {
        self.shared.dirty.store(true, Ordering::Relaxed);
    }
}

impl<'a> MainThreadHandler<'a> for AudioHostMainThread<'a> {}

impl<'a> SharedHandler<'a> for AudioHostShared {
    // v1 不开插件 GUI，也不做「处理到一半换配置」：插件要求重启 / 重新激活 /
    // 主线程回调时，宿主按「已经是最新配置」处理，什么都不做。等接入插件 GUI 时
    // 这三条才有实现的意义（那时才需要一个「待办」标志）。
    fn request_restart(&self) {}

    fn request_process(&self) {}

    fn request_callback(&self) {}
}

pub struct PluginRunner {
    /// 必须和 `processor` 一起活到实例销毁：clack-host 在 `Drop` 里不会替我们
    /// 反激活，少了这一步插件的资源会泄漏。
    instance: PluginInstance<AudioHost>,
    processor: Option<PluginAudioProcessor<AudioHost>>,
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
    params_ext: Option<PluginParams>,
    /// 插件说状态变过、还没导出。存盘时只问标脏的槽，没变过的槽一次都不碰。
    state_dirty: Arc<AtomicBool>,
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
        let state_dirty = Arc::new(AtomicBool::new(false));
        let mut instance = PluginInstance::<AudioHost>::new(
            |_| AudioHostShared {
                dirty: state_dirty.clone(),
            },
            |shared| AudioHostMainThread { shared },
            &entry,
            &plugin_id,
            &host,
        )
        .map_err(|error| format!("创建插件「{id}」失败（{error}）"))?;
        // 扩展是插件自己声明的，宿主只需查一次；都是 Copy 的轻量指针封装。
        let (state_ext, latency_ext, params_ext) = {
            let shared = instance.plugin_shared_handle();
            (
                shared.get_extension::<PluginState>(),
                shared.get_extension::<PluginLatency>(),
                shared.get_extension::<PluginParams>(),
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
        let mut processor: PluginAudioProcessor<AudioHost> = stopped.into();
        processor
            .start_processing()
            .map_err(|error| format!("启动插件「{id}」失败（{error}）"))?;
        Ok(Self {
            instance,
            processor: Some(processor),
            input_ports: AudioPorts::with_capacity(2, 1),
            output_ports: AudioPorts::with_capacity(2, 1),
            // 参数事件每块最多推一遍全表：按上限预分配，热路径上不再向系统要内存。
            input_events: EventBuffer::with_capacity(MAX_PLUGIN_PARAMS),
            output_events: EventBuffer::new(),
            left_in: vec![0.0; block_frames],
            right_in: vec![0.0; block_frames],
            left_out: vec![0.0; block_frames],
            right_out: vec![0.0; block_frames],
            block_frames,
            state_ext,
            latency_ext,
            params_ext,
            state_dirty,
        })
    }

    /// 插件（或宿主）说状态变过、还没导出。取走并清除，保证一次变化只导出一次。
    pub fn take_state_dirty(&self) -> bool {
        self.state_dirty.swap(false, Ordering::Relaxed)
    }

    /// 宿主自己改过插件的状态（手动挪参数、灌状态块）：下次存盘要重新导出。
    ///
    /// 插件没实现 state 扩展时什么都不做：存也存不出东西，标脏只是白问一遍。
    pub fn mark_state_dirty(&self) {
        if self.state_ext.is_some() {
            self.state_dirty.store(true, Ordering::Relaxed);
        }
    }

    /// 枚举插件自报的参数。加槽（以及打开工程后第一次建混音器）时调一次，
    /// 结果落进工程的 `EffectSlot::plugin_params`，界面与自动化都读那一份。
    ///
    /// 隐藏参数（`IS_HIDDEN`）与旁通参数（`IS_BYPASS`）不收：前者插件说现在不用，
    /// 后者已经由槽自己的「启用」开关表达。插件不支持 params 扩展就返回空表。
    pub fn parameters(&mut self) -> Vec<PluginParam> {
        let Some(ext) = self.params_ext else {
            return Vec::new();
        };
        let count = {
            let handle = self.instance.plugin_handle();
            ext.count(&handle)
        };
        let limit = count.min(MAX_PLUGIN_PARAMS as u32);
        let mut params = Vec::with_capacity(limit as usize);
        let mut buffer = ParamInfoBuffer::new();
        for index in 0..limit {
            let info = {
                let handle = self.instance.plugin_handle();
                ext.get_info(&handle, index, &mut buffer)
            };
            let Some(info) = info else {
                continue;
            };
            let flags = info.flags;
            if flags.contains(ParamInfoFlags::IS_HIDDEN)
                || flags.contains(ParamInfoFlags::IS_BYPASS)
            {
                continue;
            }
            let value = {
                let handle = self.instance.plugin_handle();
                ext.get_value(&handle, info.id)
            };
            params.push(PluginParam {
                id: info.id.get(),
                name: text_of(info.name),
                module: text_of(info.module),
                min: safe_bound(info.min_value, 0.0),
                max: safe_bound(info.max_value, 1.0),
                default: safe_bound(info.default_value, 0.0),
                value: safe_bound(value.unwrap_or(info.default_value), 0.0),
                stepped: flags.contains(ParamInfoFlags::IS_STEPPED),
                automatable: flags.contains(ParamInfoFlags::IS_AUTOMATABLE),
            });
        }
        // 范围反过来（手写描述符或插件写错）时宁可整个参数丢掉，也不要让界面
        // 拿着一个 min > max 的滑块。
        params.retain(|param| param.min <= param.max);
        params
    }

    /// 读一个参数的当前值。换状态块之后用它把界面上的值对齐实例。
    pub fn param_value(&mut self, id: u32) -> Option<f32> {
        let ext = self.params_ext?;
        let param_id = ClapId::from_raw(id)?;
        let value = {
            let handle = self.instance.plugin_handle();
            ext.get_value(&handle, param_id)
        };
        value.map(|value| value as f32)
    }

    /// 给插件排一个参数事件，下一块 `process_block` 开头生效。
    ///
    /// 事件全部打在块起始时刻：混音器按块处理参数，块内不插值，
    /// 和自动化「每块求值一次」的粒度一致。缓冲按上限预分配，不会在热路径分配。
    pub fn set_param(&mut self, id: u32, value: f32) {
        let Some(param_id) = ClapId::from_raw(id) else {
            return;
        };
        let event = ParamValueEvent::new(0, param_id, Pckn::match_all(), f64::from(value));
        self.input_events.push(&event);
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
    /// 存盘时才调，不在 `process_block` 的热路径上，而且只在槽标脏时调：
    /// 有些插件的 `save` 会序列化自己的采样数据，每次存盘都问一遍纯属浪费。
    /// 超过 2 MB 直接拒绝：那种块进 JSON 会让每次存盘都卡住，宁可不存也要保住工程可写。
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
        // 参数事件只对这一块有效：不清掉的话下一块会把同一批值再推一遍，
        // 缓冲也会越积越长。
        self.input_events.clear();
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

/// CLAP 的名字 / 模块名是定长字节数组，没有 NUL 结尾之外的约定。
/// 坏字节按替换字符处理：名字画不出来不该让整个槽开不起来。
fn text_of(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

/// 插件给的边界值转成 f32。NaN / 无穷退回给定的兜底，别让它进工程文件——
/// JSON 里的 NaN 会让下一次读工程直接失败。
fn safe_bound(value: f64, fallback: f32) -> f32 {
    let value = value as f32;
    if value.is_finite() { value } else { fallback }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 插件侧的 `mark_dirty` 落到宿主这一位，是「只导出标脏的槽」的前提。
    /// CLAP 那半截胶水在 clack-host 里，这里只验我们自己的实现。
    #[test]
    fn a_plugin_side_dirty_mark_reaches_the_runner_flag() {
        let dirty = Arc::new(AtomicBool::new(false));
        let shared = AudioHostShared {
            dirty: dirty.clone(),
        };
        HostStateImpl::mark_dirty(&AudioHostMainThread { shared: &shared });
        assert!(dirty.load(Ordering::Relaxed), "插件说脏了，宿主必须记下");
    }
}
