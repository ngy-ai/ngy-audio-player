//! CLAP 插件扫描：找出 `*.clap`，读出里面的插件 id / 名字。
//!
//! 扫描**不在混音线程、更不在 cpal 回调里**：动态库的 `init` 会跑插件自己的代码，
//! 可能很慢甚至卡死。UI 负责放到独立线程并做超时（ADR 0009），这里只提供同步的
//! 「一个文件 → 一份描述」纯操作，方便单独测试和重试。
//!
//! 崩溃隔离只到 `catch_unwind` 这一层：插件在 `init` 里段错误，进程照样会退。
//! 兜住段错误需要独立进程宿主，是另一条 ADR 的事。

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use clack_host::entry::PluginEntry;

use super::descriptor::PluginInfo;

/// 目录递归深度。CLAP 的标准目录是「一堆 .clap 平铺」，macOS 的 bundle 内部
/// 顶多两三层；再深多半是插件自带的资源，没必要跟着翻。
pub const MAX_SCAN_DEPTH: usize = 3;
/// 一次扫描最多看多少个条目。插件目录里塞几万个文件时，宁可少扫一些，
/// 也不能让启动卡在磁盘遍历上。
pub const MAX_SCAN_ENTRIES: usize = 20_000;

/// 收集这些目录里的 `*.clap`（Windows / Linux 是动态库文件，macOS 是 bundle 目录）。
///
/// 结果按路径排序去重；不跟随符号链接目录，避免插件目录里一个环把扫描挂住。
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in dirs {
        walk(dir, 0, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if depth > MAX_SCAN_DEPTH || found.len() >= MAX_SCAN_ENTRIES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if found.len() >= MAX_SCAN_ENTRIES {
            break;
        }
        let path = entry.path();
        if is_clap(&path) {
            found.push(path);
            continue;
        }
        // `file_type()` 不跟随符号链接：链到别的目录的不算子目录。
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk(&path, depth + 1, found);
        }
    }
}

/// Windows / Linux 上 `.clap` 是文件，macOS 上是同名 bundle 目录；两种都收。
fn is_clap(path: &Path) -> bool {
    let clap = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
    clap && (path.is_file() || path.is_dir())
}

/// 读一个 `.clap` 里所有插件的描述。
///
/// 失败一律返回中文原因，不 panic、不把 `clack_host` 的错误类型漏给上层：
/// 界面要的是「哪个文件打不开、为什么」，不是 C ABI 的细节。
pub fn describe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let display = path.display().to_string();
    let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<PluginInfo>, String> {
        // SAFETY: 只加载用户自己放进扫描目录的文件；不合规的插件仍可能造成 UB，
        // 这是进程内宿主固有的限制，见 ADR 0009。
        let entry = unsafe { PluginEntry::load(path) }
            .map_err(|error| format!("{display}：打不开动态库（{error}）"))?;
        let factory = entry
            .get_plugin_factory()
            .ok_or_else(|| format!("{display}：没有插件工厂，不是 CLAP 插件"))?;
        let mut infos = Vec::new();
        for descriptor in factory.plugin_descriptors() {
            let Some(id) = descriptor.id() else {
                continue;
            };
            let mut info = PluginInfo::new(
                path.to_path_buf(),
                id.to_string_lossy().into_owned(),
                descriptor
                    .name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
            info.vendor = descriptor
                .vendor()
                .map(|vendor| vendor.to_string_lossy().into_owned())
                .unwrap_or_default();
            info.version = descriptor
                .version()
                .map(|version| version.to_string_lossy().into_owned())
                .unwrap_or_default();
            infos.push(info);
        }
        Ok(infos)
    }));
    match outcome {
        Ok(result) => result,
        Err(_) => Err(format!("{display}：扫描时插件内部崩溃，已跳过这个插件")),
    }
}
