//! 素材丢失后的重新定位：按文件名在用户指定的目录里找回来。
//!
//! 只按文件名匹配，而且**不猜**：目录里有多个同名文件时原样报给用户。猜错的代价
//! 是悄悄把一段别的录音放进工程，比「没找到」难发现得多。
//!
//! 改名（而不是只记一个「素材根目录」）是为了让工程文件自己说清楚引用的是哪个文件；
//! 收集素材（P6-1）之后同一套解析逻辑还能继续用。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::Project;

/// 扫描目录时最多看这么多文件。用户可能随手选到盘符根目录，
/// 没有上限就等于让界面卡在一次点击上。
const MAX_SCANNED_FILES: usize = 20_000;
/// 往下找的层数上限。素材一般就在工程旁边，再深基本是别的程序的目录。
const MAX_DEPTH: usize = 8;

/// 一次重定位的结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelinkReport {
    /// 成功改写路径的片段数。
    pub relinked: usize,
    /// 有多个同名候选、因此没敢改的文件名（保留原大小写）。
    pub ambiguous: Vec<String>,
    /// 目录里根本没找到的素材。
    pub unresolved: Vec<PathBuf>,
    /// 是不是所有缺失素材都各归各家了。
    pub scanned: usize,
}

impl RelinkReport {
    /// 全部找齐、且没有歧义。
    pub fn is_complete(&self) -> bool {
        self.ambiguous.is_empty() && self.unresolved.is_empty()
    }
}

/// 工程里缺失的素材，按出现顺序去重。
pub fn missing_sources(project: &Project) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = Vec::new();
    for clip in project.tracks.iter().flat_map(|track| &track.clips) {
        if !clip.source.exists() && !missing.contains(&clip.source) {
            missing.push(clip.source.clone());
        }
    }
    missing
}

/// 在 `root` 里按文件名找回缺失素材，命中唯一候选才改写工程。
///
/// 返回统计；调用方拿它决定提示什么。这里不写盘、不动撤销栈：
/// 「改工程」和「存盘」是两件事，用户还没决定要不要保存。
pub fn relink(project: &mut Project, root: &Path) -> RelinkReport {
    let mut report = RelinkReport::default();
    let missing = missing_sources(project);
    if missing.is_empty() {
        return report;
    }

    let index = index_by_file_name(root, &mut report.scanned);

    for clip in project.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        if clip.source.exists() {
            continue;
        }
        let Some(name) = clip
            .source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        match index.get(&name.to_lowercase()).map(Vec::as_slice) {
            Some([path]) => {
                clip.source = path.clone();
                report.relinked += 1;
            }
            Some(_) => {
                if !report.ambiguous.iter().any(|known| known == &name) {
                    report.ambiguous.push(name);
                }
            }
            None => {
                let unresolved = clip.source.clone();
                if !report.unresolved.contains(&unresolved) {
                    report.unresolved.push(unresolved);
                }
            }
        }
    }

    report
}

/// 递归扫一遍目录，按「小写文件名 → 路径」建索引。
///
/// 大小写不敏感是为了 Windows / macOS：同一个 `Kick.WAV` 在工程里写成小写也能找回。
/// 索引里保留磁盘上的真实路径，改写进工程的就是将来能打开的那个。
fn index_by_file_name(root: &Path, scanned: &mut usize) -> BTreeMap<String, Vec<PathBuf>> {
    let mut index: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_DEPTH || *scanned >= MAX_SCANNED_FILES {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            // 没权限的子目录直接跳过：素材不可能全都在可读目录里，但也不能因此报错。
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
                continue;
            }
            *scanned += 1;
            let Some(name) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            index.entry(name.to_lowercase()).or_default().push(path);
            if *scanned >= MAX_SCANNED_FILES {
                break;
            }
        }
    }
    index
}
