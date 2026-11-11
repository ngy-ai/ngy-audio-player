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
    use clack_plugin::prelude::*;

    pub struct GainPlugin;
    pub struct GainProcessor;

    impl Plugin for GainPlugin {
        type AudioProcessor<'a> = GainProcessor;
        type Shared<'a> = ();
        type MainThread<'a> = ();
    }

    impl DefaultPluginFactory for GainPlugin {
        fn get_descriptor() -> PluginDescriptor {
            PluginDescriptor::new("ngy.test.gain", "测试增益")
        }

        fn new_shared(_host: HostSharedHandle<'_>) -> Result<(), PluginError> {
            Ok(())
        }

        fn new_main_thread<'a>(
            _host: HostMainThreadHandle<'a>,
            _shared: &'a (),
        ) -> Result<(), PluginError> {
            Ok(())
        }
    }

    impl<'a> PluginAudioProcessor<'a, (), ()> for GainProcessor {
        fn activate(
            _host: HostAudioProcessorHandle<'a>,
            _main_thread: &(),
            _shared: &'a (),
            _config: PluginAudioConfiguration,
        ) -> Result<Self, PluginError> {
            Ok(GainProcessor)
        }

        fn process(
            &mut self,
            _process: Process,
            mut audio: Audio,
            _events: Events,
        ) -> Result<ProcessStatus, PluginError> {
            for mut port_pair in &mut audio {
                let Some(channel_pairs) = port_pair.channels()?.into_f32() else {
                    continue;
                };
                for pair in channel_pairs {
                    match pair {
                        ChannelPair::InputOutput(input, output) => {
                            for (input, output) in input.iter().zip(output) {
                                *output = input * 2.0;
                            }
                        }
                        ChannelPair::InPlace(buffer) => {
                            for sample in buffer {
                                *sample *= 2.0;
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

    /// 造一个已经激活的 ×2 插件实例，供块处理与混音器的用例共用。
    pub fn gain_runner(rate: u32, block_frames: usize) -> super::instance::PluginRunner {
        use clack_host::prelude::PluginEntry;

        let entry = PluginEntry::load_from_clack::<SinglePluginEntry<GainPlugin>>(c"test.clap")
            .expect("静态插件应当能加载");
        super::instance::PluginRunner::from_entry(entry, "ngy.test.gain", rate, block_frames)
            .expect("插件应当能实例化并激活")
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
fn opening_a_missing_library_fails_with_a_chinese_reason() {
    let root = temp_dir("open");
    let path = root.join("absent.clap");
    let error = PluginRunner::open(&path, "ngy.test.gain", 48_000, 8)
        .err()
        .expect("库不存在时应当失败");
    assert!(error.contains("打不开插件"), "{error}");
    let _ = fs::remove_dir_all(&root);
}
