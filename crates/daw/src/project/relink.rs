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

/// 一个「有多个同名候选」的缺失素材，界面照这个逐项让用户挑。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelinkChoice {
    /// 保留工程里写的原始大小写，提示用。
    pub file_name: String,
    /// 磁盘上的真实路径，顺序按扫描结果，界面不做二次排序。
    pub candidates: Vec<PathBuf>,
}

/// 只读：列出每个歧义文件名的全部候选，不修改工程。
///
/// 和 `relink` 共用同一套索引与大小写规则；界面拿它画「逐项挑选」面板，
/// 用户没挑完之前工程一个字节都不动。
pub fn ambiguous_candidates(project: &Project, root: &Path) -> Vec<RelinkChoice> {
    let missing = missing_sources(project);
    if missing.is_empty() {
        return Vec::new();
    }
    let mut scanned = 0;
    let index = index_by_file_name(root, &mut scanned);
    let mut choices: Vec<RelinkChoice> = Vec::new();
    for path in missing {
        let Some(name) = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let key = name.to_lowercase();
        if choices
            .iter()
            .any(|choice| choice.file_name.to_lowercase() == key)
        {
            continue;
        }
        if let Some(candidates) = index.get(&key)
            && candidates.len() > 1
        {
            // 目录遍历顺序不稳：排序后面板上的选项不会每次打开都换位置。
            let mut candidates = candidates.clone();
            candidates.sort();
            choices.push(RelinkChoice {
                file_name: name,
                candidates,
            });
        }
    }
    choices
}

/// 按用户逐项挑选的结果改写工程，返回改写的片段数。
///
/// `choices` 的键是**小写文件名**，与索引一致；只改还缺着的片段，已经能打开的
/// 素材绝不换掉。不写盘、不压撤销，调用方决定什么时候同步引擎。
pub fn apply_relink_choices(project: &mut Project, choices: &BTreeMap<String, PathBuf>) -> usize {
    let mut changed = 0;
    for clip in project.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        if clip.source.exists() {
            continue;
        }
        let Some(name) = clip
            .source
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
        else {
            continue;
        };
        if let Some(path) = choices.get(&name)
            && path.exists()
        {
            clip.source = path.clone();
            changed += 1;
        }
    }
    changed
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
