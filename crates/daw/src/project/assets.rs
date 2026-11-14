//! 素材收集与相对路径：让工程目录自包含，拷到别的机器也能打开。
//!
//! 一条约定：**内存里始终是绝对路径，磁盘上尽量写相对路径**。
//! - 加载时 [`resolve`] 把相对路径按工程文件所在目录解析成绝对，播放 / 导出的代码
//!   不用关心工程放在哪儿；
//! - 保存前 [`relativized`] 把落在工程目录里的素材改回相对，整个目录搬走仍能打开。
//!
//! 收集只是把文件复制到 `<工程名>.assets/` 并把 `Clip.source` 指向那里；源文件一个都
//! 不动——用户的原素材在哪儿还在哪儿。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context as _;

use super::Project;

/// 素材目录的后缀：`song.ngyproj` → `song.assets/`。
pub const ASSETS_SUFFIX: &str = ".assets";

/// 复制素材时一次读写多少字节。
///
/// 1 MiB 是「进度条够细」与「系统调用不算多」之间的折中：一处 300 MB 的采样
/// 会报三百来次进度，取消也最多等这一块写完。
const COPY_CHUNK: usize = 1 << 20;

/// 收集结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectReport {
    /// 新复制进来的文件数（同一素材只算一次）。
    pub copied: usize,
    /// 本来就在素材目录里、不用复制的引用数。
    pub reused: usize,
    /// 磁盘上找不到的素材，原样报回去。
    pub missing: Vec<PathBuf>,
    /// 素材目录本身。
    pub dir: PathBuf,
}

/// 一次收集的进度。
///
/// 以**字节**为主：一个几百 MB 的采样就占掉一大半时间，只按「第几个素材」报的话
/// 进度条会在半分钟里一动不动。文件数也一并给出，界面想显示「3/8」时不必另算。
///
/// 「本来就在」与「找不到」的素材按整份大小一次性计入，所以进度单调、不会倒退。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CollectProgress {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub files_done: usize,
    pub files_total: usize,
}

impl CollectProgress {
    /// 0..1 的完成比例。没有字节数时退回按文件数算。
    pub fn ratio(self) -> f32 {
        if self.bytes_total > 0 {
            (self.bytes_done.min(self.bytes_total) as f64 / self.bytes_total as f64) as f32
        } else if self.files_total > 0 {
            self.files_done as f32 / self.files_total as f32
        } else {
            1.0
        }
    }
}

/// 工程的素材目录：和工程文件同级，名字取工程名加 `.assets`。
pub fn assets_dir(project_path: &Path) -> PathBuf {
    let stem = project_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into());
    project_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}{ASSETS_SUFFIX}"))
}

/// 把相对路径的 `Clip.source` 按工程目录解析成绝对路径，返回改了几个。
///
/// 加载后立刻调用：之后所有代码（解码、波形、重定位）都可以把 `source` 当绝对路径用。
pub fn resolve(project: &mut Project, project_dir: &Path) -> usize {
    let mut changed = 0;
    for clip in project.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        if clip.source.is_relative() {
            clip.source = project_dir.join(&clip.source);
            changed += 1;
        }
    }
    changed
}

/// 保存用的副本：落在 `project_dir` 里的绝对路径改成相对路径。
///
/// 返回副本而不是就地改：内存里那份要保持绝对，否则同一次会话里保存一次之后
/// 解码就可能按当前工作目录去找文件了。
pub fn relativized(project: &Project, project_dir: &Path) -> Project {
    let mut copy = project.clone();
    for clip in copy.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        if clip.source.is_absolute()
            && let Ok(rest) = clip.source.strip_prefix(project_dir)
        {
            clip.source = rest.to_path_buf();
        }
    }
    copy
}

/// 用户中途取消收集。单独一个错误类型，界面才能把它和「复制失败」分开提示。
#[derive(Debug)]
pub struct CollectCancelled;

impl std::fmt::Display for CollectCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("收集素材已取消")
    }
}

impl std::error::Error for CollectCancelled {}

/// 把工程引用到的素材复制进 [`assets_dir`]，并把 `source` 改成相对路径。
///
/// 只复制磁盘上真实存在的文件；同一路径的素材只复制一次，不同目录的同名文件会
/// 自动改名（`kick.wav` / `kick (2).wav`），绝不互相覆盖。
pub fn collect(project: &mut Project, project_path: &Path) -> anyhow::Result<CollectReport> {
    collect_cancellable(project, project_path, &AtomicBool::new(false), |_| {})
}

/// 可取消、带字节级进度的收集。
///
/// `cancel` 在每个素材开始前与每块复制前检查；取消或复制失败都会删掉**本轮**
/// 新建的副本（包括复制到一半的那份），上一轮收集好的文件一个都不动。
/// 工程同样只在全部成功后才改写。
pub fn collect_cancellable(
    project: &mut Project,
    project_path: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(CollectProgress),
) -> anyhow::Result<CollectReport> {
    let dir = assets_dir(project_path);
    let project_dir = project_path.parent().unwrap_or_else(|| Path::new("."));
    let mut report = CollectReport {
        dir: dir.clone(),
        ..CollectReport::default()
    };

    // 先算好每个源文件复制到哪儿，再动手：中途失败不能留下半套改写过的工程。
    let mut plan: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut sources: Vec<PathBuf> = Vec::new();
    for clip in project.tracks.iter().flat_map(|track| &track.clips) {
        if !sources.contains(&clip.source) {
            sources.push(clip.source.clone());
        }
    }
    let total = sources.len();

    // 先量大小：进度条要在一份几百 MB 的采样里也往前走。
    let sizes: Vec<u64> = sources
        .iter()
        .map(|source| {
            std::fs::metadata(source)
                .map(|meta| meta.len())
                .unwrap_or_default()
        })
        .collect();
    let bytes_total: u64 = sizes.iter().sum();
    let mut bytes_done = 0u64;

    let dir_created = !dir.exists() && sources.iter().any(|source| source.exists());
    if dir_created {
        std::fs::create_dir_all(&dir)
            .map_err(|error| anyhow::anyhow!("建不了素材目录 {}：{error}", dir.display()))?;
    }

    // 只记本轮真正开始写的文件：`std::fs::copy` 失败时可能已经留下半截。
    let mut created: Vec<PathBuf> = Vec::new();
    let cleanup = |created: &[PathBuf]| {
        for path in created {
            let _ = std::fs::remove_file(path);
        }
        if dir_created {
            let empty = std::fs::read_dir(&dir)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false);
            if empty {
                let _ = std::fs::remove_dir(&dir);
            }
        }
    };

    let mut taken: Vec<PathBuf> = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            cleanup(&created);
            return Err(CollectCancelled.into());
        }
        if !source.exists() {
            report.missing.push(source.clone());
            bytes_done += sizes[index];
            report_progress(&mut progress, bytes_done, bytes_total, index + 1, total);
            continue;
        }
        // 已经在素材目录里：不用复制，只要把路径写成相对。
        if source.starts_with(&dir) {
            report.reused += 1;
            bytes_done += sizes[index];
            if let Ok(rest) = source.strip_prefix(project_dir) {
                plan.push((source.clone(), rest.to_path_buf()));
            }
            report_progress(&mut progress, bytes_done, bytes_total, index + 1, total);
            continue;
        }
        let name = source
            .file_name()
            .map(|name| name.to_owned())
            .unwrap_or_else(|| std::ffi::OsString::from("material"));
        let mut target = dir.join(&name);
        let mut suffix = 2;
        while taken.contains(&target) || (target.exists() && !same_file(source, &target)) {
            let stem = Path::new(&name)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "material".into());
            let ext = Path::new(&name)
                .extension()
                .map(|ext| format!(".{}", ext.to_string_lossy()))
                .unwrap_or_default();
            target = dir.join(format!("{stem} ({suffix}){ext}"));
            suffix += 1;
            if suffix > 999 {
                break;
            }
        }
        taken.push(target.clone());

        if target.exists() {
            // 同名同大小：上一轮收集过了，直接用。
            report.reused += 1;
            bytes_done += sizes[index];
        } else {
            created.push(target.clone());
            let result = copy_with_progress(source, &target, cancel, &mut |bytes| {
                bytes_done += bytes;
                report_progress(&mut progress, bytes_done, bytes_total, index, total);
            });
            if let Err(error) = result {
                // `created` 里有这份文件的路径：半截副本会被一并删掉。
                cleanup(&created);
                return Err(if error.downcast_ref::<CollectCancelled>().is_some() {
                    CollectCancelled.into()
                } else {
                    error.context(format!(
                        "复制素材失败：{} → {}",
                        source.display(),
                        target.display()
                    ))
                });
            }
            report.copied += 1;
        }
        if let Ok(rest) = target.strip_prefix(project_dir) {
            plan.push((source.clone(), rest.to_path_buf()));
        }
        report_progress(&mut progress, bytes_done, bytes_total, index + 1, total);
    }

    // 复制全部成功后才改写工程：中途失败时工程仍是绝对路径，原来还能播。
    for clip in project.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        if let Some((_, relative)) = plan.iter().find(|(from, _)| *from == clip.source) {
            clip.source = relative.clone();
        }
    }

    Ok(report)
}

fn report_progress(
    progress: &mut impl FnMut(CollectProgress),
    bytes_done: u64,
    bytes_total: u64,
    files_done: usize,
    files_total: usize,
) {
    progress(CollectProgress {
        bytes_done,
        bytes_total,
        files_done,
        files_total,
    });
}

/// 按块复制：进度能在一份几百 MB 的采样里往前走，取消也不用等整份复制完。
///
/// 不用 `std::fs::copy`：它是一次系统调用，中途既报不了进度，也打断不了。
fn copy_with_progress(
    source: &Path,
    target: &Path,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> anyhow::Result<()> {
    let mut input =
        std::fs::File::open(source).with_context(|| format!("打不开素材 {}", source.display()))?;
    let mut output = std::fs::File::create(target)
        .with_context(|| format!("建不了副本 {}", target.display()))?;
    let mut buffer = vec![0u8; COPY_CHUNK];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CollectCancelled.into());
        }
        let read = input
            .read(&mut buffer)
            .with_context(|| format!("读素材 {} 失败", source.display()))?;
        if read == 0 {
            return Ok(());
        }
        output
            .write_all(&buffer[..read])
            .with_context(|| format!("写副本 {} 失败", target.display()))?;
        on_bytes(read as u64);
    }
}

/// 素材池里的一条：一个磁盘文件，以及工程里有多少片段引用它。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetEntry {
    /// 绝对路径（内存里的 `Clip.source` 已经是绝对）。
    pub path: PathBuf,
    /// 引用它的片段数。
    pub clips: usize,
    /// 引用它的轨道数。
    pub tracks: usize,
    /// 磁盘上的字节数；文件不在时是 `None`。
    pub bytes: Option<u64>,
    /// 是否落在本工程的素材目录里（收集过的）。
    pub collected: bool,
}

/// 工程的素材池：按路径去重，引用多的在前，同数按路径排。
///
/// 「池」是从 `Clip.source` 现算的，**不存进工程文件**：路径本来就是唯一真相，
/// 再存一份池就有两种真相，删片段时忘了同步就会漂。所以这里只回答两个问题：
/// 每个文件被几处用着、素材目录里还有哪些文件已经没人引用。
///
/// `project_path` 只用来判断「是不是已收集进 `<工程名>.assets/`」；没保存过的
/// 工程传 `None`，这时一律算成没收集。
pub fn pool(project: &Project, project_path: Option<&Path>) -> Vec<AssetEntry> {
    let dir = project_path.map(assets_dir);
    let mut entries: Vec<AssetEntry> = Vec::new();
    for track in &project.tracks {
        let mut seen_in_track: Vec<&Path> = Vec::new();
        for clip in &track.clips {
            let key = path_key(&clip.source);
            let used_in_track = seen_in_track.iter().any(|path| path_key(path) == key);
            if !used_in_track {
                seen_in_track.push(&clip.source);
            }
            match entries
                .iter_mut()
                .find(|entry| path_key(&entry.path) == key)
            {
                Some(entry) => {
                    entry.clips += 1;
                    if !used_in_track {
                        entry.tracks += 1;
                    }
                }
                None => entries.push(AssetEntry {
                    bytes: std::fs::metadata(&clip.source).ok().map(|meta| meta.len()),
                    collected: dir
                        .as_deref()
                        .is_some_and(|dir| clip.source.starts_with(dir)),
                    path: clip.source.clone(),
                    clips: 1,
                    tracks: 1,
                }),
            }
        }
    }
    entries.sort_by(|left, right| {
        right
            .clips
            .cmp(&left.clips)
            .then_with(|| left.path.cmp(&right.path))
    });
    entries
}

/// 素材目录里已经没人引用的文件（只扫这一层，收集出来的副本都是平铺的）。
///
/// 判定按 [`pool`] 的同一套路径等价关系走：工程里还引用着的绝不会出现在这里。
/// 目录不存在时返回空——没收集过就没有可清的东西。
pub fn unreferenced(project: &Project, project_path: &Path) -> Vec<PathBuf> {
    let dir = assets_dir(project_path);
    let Ok(read) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut used: Vec<String> = pool(project, Some(project_path))
        .into_iter()
        .map(|entry| path_key(&entry.path))
        .collect();
    used.sort();
    used.dedup();

    let mut unused: Vec<PathBuf> = read
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| used.binary_search(&path_key(path)).is_err())
        .collect();
    unused.sort();
    unused
}

/// 路径的等价键：Windows 上大小写不敏感，同一文件写两遍不该算成两份素材。
fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}

/// 两个路径是不是同一个文件。只比较内容长度不够，还要求同目录同名。
fn same_file(a: &Path, b: &Path) -> bool {
    let Ok(a_meta) = std::fs::metadata(a) else {
        return false;
    };
    let Ok(b_meta) = std::fs::metadata(b) else {
        return false;
    };
    a_meta.len() == b_meta.len() && a.file_name() == b.file_name()
}
