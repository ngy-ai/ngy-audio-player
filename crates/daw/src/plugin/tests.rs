//! 插件宿主的单元测：路径枚举、缓存、坏插件不带崩宿主，以及块处理的数值断言。
//!
//! 块处理用一个 `clack-plugin` 静态构造的「×2 增益」插件，不依赖机器上装没装
//! 第三方 `.clap`：这样「交错 → 平面 → 插件 → 交错」这条链路能逐样本验，
//! 而不是只靠「听着对」。

use std::fs;
use std::path::PathBuf;

use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("ngy-daw-plugin-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn touch(path: &PathBuf) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, b"not a clap library").unwrap();
}

#[test]
fn scan_only_collects_clap_files_and_bundles() {
    let root = temp_dir("scan");
    let plain = root.join("a.clap");
    let upper = root.join("b.CLAP");
    let nested = root.join("l1/l2/l3/c.clap");
    let too_deep = root.join("l1/l2/l3/l4/far.clap");
    for path in [&plain, &upper, &nested, &too_deep] {
        touch(path);
    }
    fs::write(root.join("notes.txt"), b"ignore me").unwrap();
    fs::create_dir_all(root.join("bundle.clap")).unwrap();

    let mut expected = vec![plain, upper, nested, root.join("bundle.clap")];
    expected.sort();
    let found = scan_paths(std::slice::from_ref(&root));
    assert_eq!(found, expected, "只收 .clap，深度上限之外的不收");
    assert!(!found.contains(&too_deep), "超过深度上限的不该扫到");
    assert!(found.len() <= MAX_SCAN_ENTRIES, "扫描条目数要有上限");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn overlapping_search_dirs_do_not_duplicate_paths() {
    let root = temp_dir("dedup");
    let file = root.join("fx.clap");
    touch(&file);
    fs::create_dir_all(root.join("inner")).unwrap();

    let found = scan_paths(&[root.clone(), root.join("inner"), root.clone()]);
    assert_eq!(found, vec![file]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_broken_library_reports_a_chinese_error_instead_of_panicking() {
    let root = temp_dir("broken");
    let file = root.join("broken.clap");
    touch(&file);

    let error = describe(&file).unwrap_err();
    assert!(error.contains("打不开动态库"), "{error}");
    assert!(error.contains("broken.clap"), "要写清是哪个文件：{error}");

    let missing = root.join("missing.clap");
    let error = describe(&missing).unwrap_err();
    assert!(error.contains("打不开动态库"), "{error}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cache_round_trips_finds_by_id_and_forgets_a_removed_file() {
    let root = temp_dir("cache");
    let path = root.join("plugins.json");
    let first = root.join("fx.clap");
    let second = root.join("other.clap");

    let mut cache = PluginCache::default();
    cache.merge([
        PluginInfo::new(first.clone(), "com.example.fx", "混响"),
        PluginInfo::new(first.clone(), "com.example.fx", "混响"),
        PluginInfo::new(second.clone(), "com.example.eq", "均衡"),
    ]);
    assert_eq!(cache.plugins.len(), 2, "同一 (路径, id) 只留一份");
    assert_eq!(cache.find("com.example.fx").unwrap().name, "混响");
    assert!(cache.find("com.example.nope").is_none());

    cache.save(&path).unwrap();
    let bytes = fs::read(&path).unwrap();
    let loaded = PluginCache::load(&path);
    assert_eq!(loaded.plugins, cache.plugins);
    cache.save(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes, "存→读→存字节不变");

    let mut forget = loaded;
    forget.forget_path(&first);
    assert_eq!(forget.plugins.len(), 1);
    assert!(forget.find("com.example.fx").is_none());
    assert!(forget.find("com.example.eq").is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_corrupt_cache_is_empty_not_fatal() {
    let root = temp_dir("corrupt");
    let path = root.join("plugins.json");
    fs::write(&path, b"{ this is not json").unwrap();
    assert!(PluginCache::load(&path).plugins.is_empty());

    let missing = root.join("absent.json");
    assert!(PluginCache::load(&missing).plugins.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn planar_buffers_round_trip_without_swapping_channels() {
    let input = [0.1f32, -0.2, 0.3, -0.4, 0.5, -0.6];
    let mut left = [0.0f32; 3];
    let mut right = [0.0f32; 3];
    super::instance::deinterleave(&input, &mut left, &mut right);
    assert_eq!(left, [0.1, 0.3, 0.5]);
    assert_eq!(right, [-0.2, -0.4, -0.6]);

    let mut back = input;
    super::instance::interleave(&mut back, &left, &right);
    assert_eq!(back, input, "拆开再合回去必须逐样本一致");
}

/// 一个最小 CLAP 插件：每个通道 ×2。只用于测试，编译进测试二进制而非发布产物。
///
/// 混音器的集成测也用它，所以做成 `pub(crate)`：整条「工程 → 混音器 → 插件」
/// 链路要能逐样本断言，不能只测 `PluginRunner` 自己。
pub(crate) mod gain_plugin {
    use std::ffi::CStr;
    use std::fmt::Write as _;
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicU32, Ordering};

    use clack_extensions::latency::{PluginLatency, PluginLatencyImpl};
    use clack_extensions::params::{
        ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams,
        PluginMainThreadParams, PluginParams,
    };
    use clack_extensions::state::{PluginState, PluginStateImpl};
    use clack_host::stream::{InputStream, OutputStream};
    use clack_plugin::events::event_types::ParamValueEvent;
    use clack_plugin::prelude::*;
    use clack_plugin::utils::Cookie;

    /// 默认倍率；状态块里存的也是这个 f32 的位模式。
    pub const DEFAULT_GAIN: f32 = 2.0;
    /// 插件自报的处理延迟，用来验「自报值 → 工程 → PDC」这条链。
    pub const LATENCY: u32 = 128;
    /// 唯一一个可自动化参数的 id 与范围。
    pub const GAIN_PARAM_ID: u32 = 1;
    pub const GAIN_MIN: f32 = 0.5;
    pub const GAIN_MAX: f32 = 4.0;

    /// `PluginShared` 没有 blanket impl，而孤儿规则不允许给 `Arc` 直接实现外部 trait，
    /// 所以包一层本地类型。用原子量是因为音频处理器要跨线程读倍率。
    pub struct Gain(std::sync::Arc<AtomicU32>);

    impl<'a> PluginShared<'a> for Gain {}

    pub struct GainPlugin;
    pub struct GainMainThread<'a> {
        gain: &'a Gain,
    }
    pub struct GainProcessor<'a> {
        gain: &'a Gain,
    }

    impl Plugin for GainPlugin {
        type AudioProcessor<'a> = GainProcessor<'a>;
        type Shared<'a> = Gain;
        type MainThread<'a> = GainMainThread<'a>;

        fn declare_extensions(
            builder: &mut PluginExtensions<Self>,
            _shared: Option<&Self::Shared<'_>>,
        ) {
            builder.register::<PluginState>();
            builder.register::<PluginLatency>();
            builder.register::<PluginParams>();
        }
    }

    impl DefaultPluginFactory for GainPlugin {
        fn get_descriptor() -> PluginDescriptor {
            PluginDescriptor::new("ngy.test.gain", "测试增益")
        }

        fn new_shared(_host: HostSharedHandle<'_>) -> Result<Gain, PluginError> {
            Ok(Gain(std::sync::Arc::new(AtomicU32::new(
                DEFAULT_GAIN.to_bits(),
            ))))
        }

        fn new_main_thread<'a>(
            _host: HostMainThreadHandle<'a>,
            shared: &'a Gain,
        ) -> Result<GainMainThread<'a>, PluginError> {
            Ok(GainMainThread { gain: shared })
        }
    }

    impl<'a> PluginMainThread<'a, Gain> for GainMainThread<'a> {}

    impl PluginStateImpl for GainMainThread<'_> {
        fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
            output
                .write_all(&self.gain.0.load(Ordering::Relaxed).to_le_bytes())
                .map_err(|_| PluginError::Message("写出状态失败"))
        }

        fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
            let mut bytes = [0u8; 4];
            input
                .read_exact(&mut bytes)
                .map_err(|_| PluginError::Message("读取状态失败"))?;
            self.gain
                .0
                .store(u32::from_le_bytes(bytes), Ordering::Relaxed);
            Ok(())
        }
    }

    impl PluginLatencyImpl for GainMainThread<'_> {
        fn get(&self) -> u32 {
            LATENCY
        }
    }

    /// 参数表只有一个「增益」：倍率，范围 0.5–4.0，可自动化。
    impl PluginMainThreadParams for GainMainThread<'_> {
        fn count(&self) -> u32 {
            1
        }

        fn get_info(&self, param_index: u32, info: &mut ParamInfoWriter) {
            if param_index != 0 {
                return;
            }
            info.set(&ParamInfo {
                id: ClapId::new(GAIN_PARAM_ID),
                flags: ParamInfoFlags::IS_AUTOMATABLE,
                cookie: Cookie::empty(),
                name: b"Gain\0",
                module: b"",
                min_value: f64::from(GAIN_MIN),
                max_value: f64::from(GAIN_MAX),
                default_value: f64::from(DEFAULT_GAIN),
            });
        }

        fn get_value(&self, param_id: ClapId) -> Option<f64> {
            (param_id.get() == GAIN_PARAM_ID)
                .then(|| f64::from(f32::from_bits(self.gain.0.load(Ordering::Relaxed))))
        }

        fn value_to_text(
            &self,
            _param_id: ClapId,
            value: f64,
            writer: &mut ParamDisplayWriter,
        ) -> core::fmt::Result {
            write!(writer, "{value:.2}")
        }

        fn text_to_value(&self, _param_id: ClapId, text: &CStr) -> Option<f64> {
            text.to_str().ok()?.parse().ok()
        }

        fn flush(&self, _input_parameter_changes: &InputEvents, _output: &mut OutputEvents) {}
    }

    impl PluginAudioProcessorParams for GainProcessor<'_> {
        fn flush(&mut self, input_parameter_changes: &InputEvents, _output: &mut OutputEvents) {
            apply_events(self.gain, input_parameter_changes);
        }
    }

    /// 把参数事件里的值搬进共享原子量。宿主在块起始时刻推事件，插件按块生效。
    fn apply_events(gain: &Gain, events: &InputEvents) {
        for event in events {
            let Some(param) = event.as_event::<ParamValueEvent>() else {
                continue;
            };
            if param.param_id().map(ClapId::get) != Some(GAIN_PARAM_ID) {
                continue;
            }
            gain.0
                .store((param.value() as f32).to_bits(), Ordering::Relaxed);
        }
    }

    impl<'a> PluginAudioProcessor<'a, Gain, GainMainThread<'a>> for GainProcessor<'a> {
        fn activate(
            _host: HostAudioProcessorHandle<'a>,
            _main_thread: &GainMainThread<'a>,
            shared: &'a Gain,
            _config: PluginAudioConfiguration,
        ) -> Result<Self, PluginError> {
            Ok(GainProcessor { gain: shared })
        }

        fn process(
            &mut self,
            _process: Process,
            mut audio: Audio,
            events: Events,
        ) -> Result<ProcessStatus, PluginError> {
            // 参数事件在块起始时刻到达：先应用，再按新倍率处理这一块。
            apply_events(self.gain, events.input);
            let gain = f32::from_bits(self.gain.0.load(Ordering::Relaxed));
            for mut port_pair in &mut audio {
                let Some(channel_pairs) = port_pair.channels()?.into_f32() else {
                    continue;
                };
                for pair in channel_pairs {
                    match pair {
                        ChannelPair::InputOutput(input, output) => {
                            for (input, output) in input.iter().zip(output) {
                                *output = input * gain;
                            }
                        }
                        ChannelPair::InPlace(buffer) => {
                            for sample in buffer {
                                *sample *= gain;
                            }
                        }
                        ChannelPair::OutputOnly(buffer) => buffer.fill(0.0),
                        ChannelPair::InputOnly(_) => {}
                    }
                }
            }
            Ok(ProcessStatus::Continue)
        }
    }

    /// 造一份「倍率 = gain」的状态块，供测试模拟工程里存过的插件状态。
    pub fn state_for(gain: f32) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(gain.to_bits().to_le_bytes())
    }

    /// 造一个已经激活的插件实例，供块处理与混音器的用例共用。
    pub fn gain_runner(rate: u32, block_frames: usize) -> super::instance::PluginRunner {
        runner_with_state(rate, block_frames, None)
    }

    pub fn runner_with_state(
        rate: u32,
        block_frames: usize,
        state: Option<&str>,
    ) -> super::instance::PluginRunner {
        try_state(rate, block_frames, state.unwrap_or_default()).expect("插件应当能实例化并激活")
    }

    /// 状态块写坏时要能拿到中文错误，所以留一个不 unwrap 的入口。
    pub fn try_state(
        rate: u32,
        block_frames: usize,
        state: &str,
    ) -> Result<super::instance::PluginRunner, String> {
        use clack_host::prelude::PluginEntry;

        let entry = PluginEntry::load_from_clack::<SinglePluginEntry<GainPlugin>>(c"test.clap")
            .expect("静态插件应当能加载");
        let state = (!state.is_empty()).then_some(state);
        super::instance::PluginRunner::from_entry(entry, "ngy.test.gain", rate, block_frames, state)
    }
}

#[test]
fn a_static_clap_plugin_doubles_every_sample_of_a_block() {
    let mut runner = gain_plugin::gain_runner(48_000, 8);

    let mut block = vec![0.1f32, -0.2, 0.3, -0.4, 0.5, -0.6];
    runner.process_block(&mut block).expect("处理这一块");
    let expected = [0.2f32, -0.4, 0.6, -0.8, 1.0, -1.2];
    assert_eq!(block, expected, "左右声道不能串，×2 要逐样本精确");

    runner.reset();
    runner
        .process_block(&mut block)
        .expect("reset 后还能继续处理");
    assert_eq!(block, [0.4f32, -0.8, 1.2, -1.6, 2.0, -2.4]);

    let mut too_long = vec![0.0f32; 9 * 2];
    let error = runner.process_block(&mut too_long).unwrap_err();
    assert!(error.contains("超过预分配"), "{error}");
}

#[test]
fn plugin_dirs_puts_custom_first_expands_home_and_dedups() {
    let standard = vec![
        PathBuf::from("~/standard"),
        PathBuf::from("/system"),
        PathBuf::from("/system"),
    ];
    // 用 join_paths 造多目录串：Windows 的分号与 Unix 的冒号由标准库处理。
    let custom = std::env::join_paths(["/custom", "/system"]).unwrap();
    let home = std::path::Path::new("/home/me");

    let dirs = super::dirs::plugin_dirs(standard, Some(&custom), Some(home));
    assert_eq!(
        dirs,
        vec![
            PathBuf::from("/custom"),
            PathBuf::from("/system"),
            home.join("standard"),
        ],
        "自定义在前、~ 展开、同一路径只留一份"
    );
}

#[test]
fn without_a_home_tilde_paths_are_kept_as_written() {
    let dirs = super::dirs::plugin_dirs(vec![PathBuf::from("~/.clap")], None, None);
    assert_eq!(dirs, vec![PathBuf::from("~/.clap")]);
    assert!(
        !super::default_plugin_dirs().is_empty(),
        "标准目录至少要有一个"
    );
}

#[test]
fn scan_all_reports_a_bad_library_without_losing_the_rest() {
    let root = temp_dir("scan-all");
    touch(&root.join("broken.clap"));
    fs::write(root.join("notes.txt"), b"ignore").unwrap();

    let report = scan_all(std::slice::from_ref(&root));
    assert!(report.plugins.is_empty(), "假库里没有插件");
    assert_eq!(report.errors.len(), 1, "一个坏文件只记一条");
    assert!(
        report.errors[0].contains("broken.clap"),
        "{}",
        report.errors[0]
    );
    assert!(!report.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scan_all_of_an_empty_directory_is_empty() {
    let root = temp_dir("scan-empty");
    let report = scan_all(std::slice::from_ref(&root));
    assert!(report.is_empty());
    assert_eq!(report, super::ScanReport::default());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plugin_state_round_trips_and_really_changes_the_dsp() {
    let mut fresh = gain_plugin::gain_runner(48_000, 8);
    let saved = fresh
        .save_state()
        .unwrap()
        .expect("测试插件实现了 state 扩展");
    assert_eq!(saved, gain_plugin::state_for(gain_plugin::DEFAULT_GAIN));

    // 工程里存的是 3.0 倍：新实例要在激活前把它灌回去，输出也跟着变。
    let stored = gain_plugin::state_for(3.0);
    let mut restored = gain_plugin::runner_with_state(48_000, 8, Some(&stored));
    assert_eq!(
        restored.save_state().unwrap().as_deref(),
        Some(stored.as_str())
    );
    let mut block = vec![0.1f32, -0.2];
    restored.process_block(&mut block).unwrap();
    assert!((block[0] - 0.3).abs() < 1e-6, "左声道没按状态变：{block:?}");
    assert!((block[1] + 0.6).abs() < 1e-6, "右声道没按状态变：{block:?}");

    // 默认实例仍是 2 倍，两个实例的状态不互相污染。
    let mut same = vec![0.1f32, -0.2];
    fresh.process_block(&mut same).unwrap();
    assert!((same[0] - 0.2).abs() < 1e-6, "{same:?}");
}

#[test]
fn a_plugin_reports_its_own_latency() {
    let mut runner = gain_plugin::gain_runner(48_000, 8);
    assert_eq!(runner.latency_frames(), gain_plugin::LATENCY);
}

#[test]
fn the_dirty_flag_is_taken_once_and_only_exports_when_set() {
    let runner = gain_plugin::gain_runner(48_000, 8);
    assert!(!runner.take_state_dirty(), "刚建好的实例不该是脏的");

    // 宿主手动挪参数：CLAP 约定这就算状态变过。
    runner.mark_state_dirty();
    assert!(runner.take_state_dirty(), "标过脏就要重新导出");
    assert!(
        !runner.take_state_dirty(),
        "取走一次就清掉：一次变化只导出一次，不做无谓的 save"
    );
}

#[test]
fn plugin_parameters_are_enumerated_with_name_range_and_current_value() {
    let mut runner = gain_plugin::runner_with_state(48_000, 8, Some(&gain_plugin::state_for(3.0)));
    let params = runner.parameters();
    assert_eq!(params.len(), 1, "测试插件只有一个参数");
    let param = &params[0];
    assert_eq!(param.id, gain_plugin::GAIN_PARAM_ID);
    assert_eq!(param.name, "Gain");
    assert_eq!(param.min, gain_plugin::GAIN_MIN);
    assert_eq!(param.max, gain_plugin::GAIN_MAX);
    assert_eq!(param.default, gain_plugin::DEFAULT_GAIN);
    assert!(param.automatable, "插件声明了可自动化");
    assert!(!param.stepped);
    assert_eq!(
        param.value, 3.0,
        "当前值要读实例，而不是照抄默认值：状态块已经把倍率改成了 3"
    );
}

#[test]
fn a_parameter_event_changes_the_dsp_and_does_not_leak_into_the_next_block() {
    let mut runner = gain_plugin::gain_runner(48_000, 8);
    runner.set_param(gain_plugin::GAIN_PARAM_ID, 3.0);

    let mut block = vec![0.1f32, -0.2];
    runner.process_block(&mut block).unwrap();
    assert!((block[0] - 0.3).abs() < 1e-6, "{block:?}");
    assert!((block[1] + 0.6).abs() < 1e-6, "{block:?}");

    // 事件只对一块有效，但值已经落到插件里：下一块仍是 ×3。
    let mut next = vec![0.1f32, -0.2];
    runner.process_block(&mut next).unwrap();
    assert!((next[0] - 0.3).abs() < 1e-6, "事件不该每块重推：{next:?}");
}

#[test]
fn a_broken_or_oversized_state_block_is_rejected() {
    let error = gain_plugin::try_state(48_000, 8, "这不是 base64 !!")
        .err()
        .expect("坏状态块要拒绝");
    assert!(error.contains("base64"), "{error}");

    let oversized = "A".repeat(crate::project::MAX_PLUGIN_STATE_BYTES / 3 * 4 + 8);
    let error = gain_plugin::try_state(48_000, 8, &oversized)
        .err()
        .expect("超大状态块要拒绝");
    assert!(error.contains("上限"), "{error}");
}

#[test]
fn opening_a_missing_library_fails_with_a_chinese_reason() {
    let root = temp_dir("open");
    let path = root.join("absent.clap");
    let error = PluginRunner::open(&path, "ngy.test.gain", 48_000, 8)
        .err()
        .expect("库不存在时应当失败");
    assert!(error.contains("打不开插件"), "{error}");
    let _ = fs::remove_dir_all(&root);
}
