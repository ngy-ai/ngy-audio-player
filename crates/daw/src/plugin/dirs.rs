//! CLAP 插件的标准搜索目录。
//!
//! CLAP 规范给每个平台定了默认安装位置；用户还可以用 `CLAP_PATH` 追加自己的目录
//! （多个目录按平台分隔符分开）。这里只**算路径**，不做 IO：目录在不在、能不能
//! 打开，交给 `scan_paths` 处理——这样目录规则可以纯函数单测，不必造三台机器。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// 追加搜索目录的环境变量。放在最前面：用户自己装的位置优先于系统目录。
pub const CLAP_PATH_ENV: &str = "CLAP_PATH";

/// 本次扫描要翻哪些目录。结果已展开 `~` 并去重，但不保证目录存在。
pub fn default_plugin_dirs() -> Vec<PathBuf> {
    let home = home_dir();
    let custom = std::env::var_os(CLAP_PATH_ENV);
    plugin_dirs(standard_dirs(), custom.as_deref(), home.as_deref())
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

#[cfg(windows)]
fn standard_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for key in ["COMMONPROGRAMFILES", "LOCALAPPDATA", "APPDATA"] {
        if let Some(base) = std::env::var_os(key) {
            dirs.push(PathBuf::from(base).join("CLAP"));
        }
    }
    dirs.push(PathBuf::from("~/AppData/Local/Programs/Common/CLAP"));
    dirs
}

#[cfg(target_os = "macos")]
fn standard_dirs() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/Library/Audio/Plug-Ins/CLAP"),
        PathBuf::from("~/Library/Audio/Plug-Ins/CLAP"),
    ]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn standard_dirs() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/usr/lib/clap"),
        PathBuf::from("/usr/local/lib/clap"),
        PathBuf::from("~/.clap"),
        PathBuf::from("~/.local/lib/clap"),
    ]
}

/// 纯函数：自定义目录在前、标准目录在后，展开 `~`，按路径去重并保持顺序。
///
/// 用 `std::env::split_paths` 解析 `CLAP_PATH`：Windows 是分号、Unix 是冒号，
/// 自己按字符切会在另一平台上把路径切坏。
pub(crate) fn plugin_dirs(
    standard: Vec<PathBuf>,
    custom: Option<&OsStr>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut all = Vec::new();
    if let Some(value) = custom {
        all.extend(std::env::split_paths(value));
    }
    all.extend(standard);
    let mut result: Vec<PathBuf> = Vec::new();
    for path in all {
        let expanded = expand_home(&path, home);
        if !result.contains(&expanded) {
            result.push(expanded);
        }
    }
    result
}

/// 没有 HOME 时原样保留 `~`：至少让用户在诊断里看见这个路径没解析成相对路径。
fn expand_home(path: &Path, home: Option<&Path>) -> PathBuf {
    let Ok(rest) = path.strip_prefix("~") else {
        return path.to_path_buf();
    };
    match home {
        Some(home) => home.join(rest),
        None => path.to_path_buf(),
    }
}
