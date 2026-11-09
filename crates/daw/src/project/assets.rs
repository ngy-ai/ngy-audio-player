//! 素材收集与相对路径：让工程目录自包含，拷到别的机器也能打开。
//!
//! 一条约定：**内存里始终是绝对路径，磁盘上尽量写相对路径**。
//! - 加载时 [`resolve`] 把相对路径按工程文件所在目录解析成绝对，播放 / 导出的代码
//!   不用关心工程放在哪儿；
//! - 保存前 [`relativized`] 把落在工程目录里的素材改回相对，整个目录搬走仍能打开。
//!
//! 收集只是把文件复制到 `<工程名>.assets/` 并把 `Clip.source` 指向那里；源文件一个都
//! 不动——用户的原素材在哪儿还在哪儿。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::Project;

/// 素材目录的后缀：`song.ngyproj` → `song.assets/`。
pub const ASSETS_SUFFIX: &str = ".assets";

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
    collect_cancellable(project, project_path, &AtomicBool::new(false), |_, _| {})
}

/// 可取消、带进度的收集。
///
/// `cancel` 在每个素材开始前检查；取消或复制失败都会删掉**本轮**新建的副本，
/// 上一轮收集好的文件一个都不动。工程同样只在全部成功后才改写。
pub fn collect_cancellable(
    project: &mut Project,
    project_path: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(usize, usize),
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
            progress(index + 1, total);
            continue;
        }
        // 已经在素材目录里：不用复制，只要把路径写成相对。
        if source.starts_with(&dir) {
            report.reused += 1;
            if let Ok(rest) = source.strip_prefix(project_dir) {
                plan.push((source.clone(), rest.to_path_buf()));
            }
            progress(index + 1, total);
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
        } else {
            created.push(target.clone());
            std::fs::copy(source, &target).map_err(|error| {
                cleanup(&created);
                anyhow::anyhow!(
                    "复制素材失败：{} → {}：{error}",
                    source.display(),
                    target.display()
                )
            })?;
            report.copied += 1;
        }
        if let Ok(rest) = target.strip_prefix(project_dir) {
            plan.push((source.clone(), rest.to_path_buf()));
        }
        progress(index + 1, total);
    }

    // 复制全部成功后才改写工程：中途失败时工程仍是绝对路径，原来还能播。
    for clip in project.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        if let Some((_, relative)) = plan.iter().find(|(from, _)| *from == clip.source) {
            clip.source = relative.clone();
        }
    }

    Ok(report)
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
