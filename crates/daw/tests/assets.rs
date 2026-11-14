//! 素材收集：工程目录自包含，拷到别的机器仍能打开。
//!
//! 全部在临时目录里跑：复制、改路径、存盘、把原素材删掉，再看能不能读回来。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ngy_daw::project::{
    self, Clip, CollectCancelled, Project, assets_dir, collect, collect_cancellable, relativized,
};

const RATE: u32 = 48_000;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-daw-assets-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn write(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("建父目录");
    }
    std::fs::write(path, b"fake-audio").expect("写占位素材");
    path.to_path_buf()
}

fn project_with(sources: &[&Path]) -> Project {
    let mut project = Project::new("收集", RATE);
    let track = project.add_track("人声");
    for (index, source) in sources.iter().enumerate() {
        project
            .add_clip(
                track,
                Clip::new(source.to_path_buf(), index as u64 * 100, RATE as u64),
            )
            .expect("轨还在");
    }
    project
}

fn sources(project: &Project) -> Vec<PathBuf> {
    project
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .map(|clip| clip.source.clone())
        .collect()
}

#[test]
fn collecting_copies_material_next_to_the_project_and_makes_paths_relative() {
    let root = temp_dir("basic");
    let project_path = root.join("song.ngyproj");
    let material = write(&root.join("外景/人声.wav"));
    let mut project = project_with(&[&material]);

    let report = collect(&mut project, &project_path).expect("收集素材");
    assert_eq!(report.copied, 1, "{report:?}");
    assert_eq!(report.dir, assets_dir(&project_path));
    assert!(root.join("song.assets/人声.wav").is_file(), "副本要落地");
    assert!(material.is_file(), "源文件不能被搬走");

    let stored = &sources(&project)[0];
    assert!(stored.is_relative(), "工程里要写成相对路径：{stored:?}");
    assert_eq!(stored, Path::new("song.assets/人声.wav"));
}

#[test]
fn collecting_twice_does_not_copy_again() {
    let root = temp_dir("twice");
    let project_path = root.join("song.ngyproj");
    let material = write(&root.join("src/kick.wav"));
    let mut project = project_with(&[&material]);

    let first = collect(&mut project, &project_path).expect("收集素材");
    assert_eq!(first.copied, 1);

    // 第二次：路径已经是相对的，按工程目录算出来就在素材目录里。
    let abs = root.join(&sources(&project)[0]);
    let mut again = project_with(&[&abs]);
    let second = collect(&mut again, &project_path).expect("收集素材");
    assert_eq!(second.copied, 0, "已经在素材目录里就不该再复制");
    assert_eq!(second.reused, 1, "{second:?}");
}

#[test]
fn one_file_used_by_several_clips_is_copied_once() {
    let root = temp_dir("shared");
    let project_path = root.join("song.ngyproj");
    let material = write(&root.join("src/loop.wav"));
    let mut project = project_with(&[&material, &material]);

    let report = collect(&mut project, &project_path).expect("收集素材");
    assert_eq!(report.copied, 1, "同一素材只复制一份：{report:?}");
    let stored = sources(&project);
    assert_eq!(stored[0], stored[1], "两个片段指向同一个副本");
    assert_eq!(stored[0], Path::new("song.assets/loop.wav"));
}

#[test]
fn two_different_files_with_the_same_name_do_not_overwrite_each_other() {
    let root = temp_dir("clash");
    let project_path = root.join("song.ngyproj");
    let a = write(&root.join("take-a/kick.wav"));
    let b = write(&root.join("take-b/kick.wav"));
    let mut project = project_with(&[&a, &b]);

    let report = collect(&mut project, &project_path).expect("收集素材");
    assert_eq!(report.copied, 2, "两个不同的文件都要复制：{report:?}");
    let stored = sources(&project);
    assert_ne!(stored[0], stored[1], "同名文件必须分开存：{stored:?}");
    assert!(root.join(&stored[0]).is_file());
    assert!(root.join(&stored[1]).is_file());
}

#[test]
fn a_source_that_is_already_gone_is_reported_not_faked() {
    let root = temp_dir("missing");
    let project_path = root.join("song.ngyproj");
    let gone = root.join("src/丢了.wav");
    let mut project = project_with(&[&gone]);

    let report = collect(&mut project, &project_path).expect("收集素材");
    assert_eq!(report.copied, 0);
    assert_eq!(report.missing, vec![gone.clone()]);
    assert_eq!(
        sources(&project),
        vec![gone],
        "找不到的素材保持原路径，方便之后重定位"
    );
}

#[test]
fn a_collected_project_still_opens_after_the_originals_are_moved_away() {
    let root = temp_dir("portable");
    let project_path = root.join("song.ngyproj");
    let original = write(&root.join("外景/vox.wav"));
    let mut project = project_with(&[&original]);

    collect(&mut project, &project_path).expect("收集素材");
    project::save(&project, &project_path).expect("保存工程");

    // 相当于用户把整个工程目录拷走：原素材不在了。
    std::fs::remove_file(&original).expect("删掉原素材");
    assert!(!original.exists());

    let loaded = project::load(&project_path).expect("工程要能打开");
    let stored = &sources(&loaded)[0];
    assert!(stored.is_absolute(), "读回来要解析成绝对路径：{stored:?}");
    assert!(stored.is_file(), "解析出来的副本要真实存在：{stored:?}");
    assert_eq!(stored, &root.join("song.assets/vox.wav"));
}

#[test]
fn material_outside_the_project_folder_stays_absolute() {
    let root = temp_dir("outside");
    let project_dir = root.join("工程");
    std::fs::create_dir_all(&project_dir).expect("建工程目录");
    let project_path = project_dir.join("song.ngyproj");
    let outside = write(&root.join("别处/bgm.wav"));
    let mut project = project_with(&[&outside]);

    let stored = relativized(&project, &project_dir);
    assert_eq!(sources(&stored), vec![outside], "工程目录外的不该变相对");

    collect(&mut project, &project_path).expect("收集素材");
    let inside = relativized(&project, &project_dir);
    assert_eq!(
        sources(&inside)[0],
        Path::new("song.assets/bgm.wav"),
        "收集进来的才写相对"
    );
}

#[test]
fn loading_resolves_relative_paths_against_the_project_file() {
    let root = temp_dir("resolve");
    let project_path = root.join("song.ngyproj");
    std::fs::create_dir_all(root.join("song.assets")).expect("建素材目录");
    write(&root.join("song.assets/a.wav"));

    let mut project = Project::new("相对", RATE);
    let track = project.add_track("人声");
    project
        .add_clip(track, Clip::new("song.assets/a.wav".into(), 0, RATE as u64))
        .expect("轨还在");
    project::save(&project, &project_path).expect("保存");

    let loaded = project::load(&project_path).expect("打开");
    assert_eq!(sources(&loaded)[0], root.join("song.assets/a.wav"));
}

#[test]
fn cancelling_midway_removes_every_file_copied_in_this_run() {
    let root = temp_dir("cancel");
    let project_path = root.join("song.ngyproj");
    let a = write(&root.join("src/a.wav"));
    let b = write(&root.join("src/b.wav"));
    let mut project = project_with(&[&a, &b]);

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let error = collect_cancellable(&mut project, &project_path, &cancel, |progress| {
        // 第一份刚落盘就取消：下一轮开头必须把本轮副本全部收走。
        if progress.files_done == 1 {
            flag.store(true, Ordering::Relaxed);
        }
    })
    .expect_err("取消应当作为错误返回");
    assert!(
        error.downcast_ref::<CollectCancelled>().is_some(),
        "要和真正的复制失败区分开：{error:#}"
    );
    assert!(
        !root.join("song.assets/a.wav").exists(),
        "本轮复制的第一份文件不能留下"
    );
    assert!(
        !root.join("song.assets").exists(),
        "本轮新建的空素材目录也该收掉"
    );
    assert_eq!(sources(&project), vec![a, b], "取消不该改写工程");
}

#[test]
fn cancelling_keeps_assets_from_an_earlier_run() {
    let root = temp_dir("cancel-keep");
    let project_path = root.join("song.ngyproj");
    let keep = write(&root.join("song.assets/keep.wav"));
    let a = write(&root.join("src/a.wav"));
    let b = write(&root.join("src/b.wav"));
    let mut project = project_with(&[&a, &b]);

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let _ = collect_cancellable(&mut project, &project_path, &cancel, |progress| {
        if progress.files_done == 1 {
            flag.store(true, Ordering::Relaxed);
        }
    })
    .expect_err("应当被取消");

    assert!(keep.is_file(), "上一轮收集好的素材一个都不能删");
    assert!(
        !root.join("song.assets/a.wav").exists(),
        "只删本轮新建的副本"
    );
}

/// 写一个指定大小的占位素材：只看字节数，内容无所谓。
fn write_sized(path: &Path, bytes: usize) -> PathBuf {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("建父目录");
    }
    std::fs::write(path, vec![0u8; bytes]).expect("写大素材");
    path.to_path_buf()
}

#[test]
fn progress_moves_inside_a_single_big_file() {
    // 只按「第几个素材」报的话，一份 3 MB 的采样会让进度条一直停在 0%。
    let root = temp_dir("bytes");
    let project_path = root.join("song.ngyproj");
    let big = write_sized(&root.join("src/big.wav"), 3 * 1024 * 1024 + 123);
    let mut project = project_with(&[&big]);

    let mut seen: Vec<project::CollectProgress> = Vec::new();
    collect_cancellable(
        &mut project,
        &project_path,
        &AtomicBool::new(false),
        |progress| seen.push(progress),
    )
    .expect("收集素材");

    let total = seen.last().expect("至少报一次进度").bytes_total;
    assert_eq!(total, 3 * 1024 * 1024 + 123, "总字节按文件大小算");
    let middle = seen
        .iter()
        .filter(|progress| progress.bytes_done > 0 && progress.bytes_done < total)
        .count();
    assert!(middle >= 2, "3 MB 的文件应当报多次中间进度，实际 {middle}");
    assert!(
        seen.windows(2)
            .all(|pair| pair[1].bytes_done >= pair[0].bytes_done),
        "进度不该倒退"
    );
    let last = seen.last().expect("至少报一次进度");
    assert_eq!(last.bytes_done, total, "跑完时字节数应当相等");
    assert_eq!(last.ratio(), 1.0);
    assert_eq!(last.files_done, 1);
}

#[test]
fn cancelling_inside_a_big_file_leaves_no_half_copy() {
    let root = temp_dir("cancel-bytes");
    let project_path = root.join("song.ngyproj");
    let big = write_sized(&root.join("src/big.wav"), 4 * 1024 * 1024);
    let mut project = project_with(&[&big]);

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let error = collect_cancellable(&mut project, &project_path, &cancel, |progress| {
        // 已经写进去一点、但整份还没完：这正是「复制到一半」的时刻。
        if progress.bytes_done > 0 && progress.bytes_done < progress.bytes_total / 2 {
            flag.store(true, Ordering::Relaxed);
        }
    })
    .expect_err("取消应当作为错误返回");

    assert!(
        error.downcast_ref::<CollectCancelled>().is_some(),
        "要和真正的复制失败区分开：{error:#}"
    );
    assert!(
        !root.join("song.assets/big.wav").exists(),
        "复制到一半的副本不能留下"
    );
    assert!(!root.join("song.assets").exists(), "空素材目录也该收掉");
    assert_eq!(sources(&project), vec![big], "取消不该改写工程");
}

/// 素材池按路径去重、引用多的在前；同一条轨里用两次只算一条轨。
#[test]
fn the_pool_counts_references_per_file_and_per_track() {
    let root = temp_dir("pool");
    let project_path = root.join("song.ngyproj");
    let kick = write(&root.join("鼓/kick.wav"));
    let vox = write(&root.join("人声.wav"));
    let gone = root.join("丢了.wav");

    let mut project = Project::new("池", RATE);
    let drums = project.add_track("鼓");
    let voice = project.add_track("唱");
    for offset in [0, RATE as u64] {
        project
            .add_clip(drums, Clip::new(kick.clone(), offset, RATE as u64))
            .expect("轨还在");
    }
    project
        .add_clip(voice, Clip::new(vox.clone(), 0, RATE as u64))
        .expect("轨还在");
    project
        .add_clip(voice, Clip::new(gone.clone(), 0, RATE as u64))
        .expect("轨还在");

    let pool = project::pool(&project, Some(&project_path));
    assert_eq!(pool.len(), 3, "三个不同文件");
    assert_eq!(pool[0].path, kick, "引用最多的排最前");
    assert_eq!(pool[0].clips, 2);
    assert_eq!(pool[0].tracks, 1, "同一条轨里用两次只算一条轨");
    assert_eq!(pool[0].bytes, Some(10), "假素材是 10 个字节");
    assert!(!pool[0].collected, "还没收集");

    let missing = pool
        .iter()
        .find(|entry| entry.path == gone)
        .expect("找不到的文件也要列出来");
    assert_eq!(missing.bytes, None, "文件不在时没有大小");
}

/// 清理只列素材目录里没人引用的文件；工程还在用的、目录外的都不动。
#[test]
fn unreferenced_lists_only_orphans_in_the_assets_dir() {
    let root = temp_dir("orphans");
    let project_path = root.join("song.ngyproj");
    let dir = assets_dir(&project_path);
    let used = write(&dir.join("用过.wav"));
    let orphan = write(&dir.join("没人要.wav"));
    let elsewhere = write(&root.join("别处/不在素材目录.wav"));

    let mut project = Project::new("孤儿", RATE);
    let track = project.add_track("轨");
    project
        .add_clip(track, Clip::new(used, 0, RATE as u64))
        .expect("轨还在");
    project
        .add_clip(track, Clip::new(elsewhere, RATE as u64, RATE as u64))
        .expect("轨还在");

    assert_eq!(
        project::unreferenced(&project, &project_path),
        vec![orphan.clone()]
    );
    std::fs::remove_file(&orphan).expect("删掉孤儿");
    assert!(project::unreferenced(&project, &project_path).is_empty());
}

/// 收集之后池里标成「已收集」，素材目录里也就没有孤儿。
#[test]
fn collected_material_is_marked_and_leaves_no_orphans() {
    let root = temp_dir("collected");
    let project_path = root.join("song.ngyproj");
    let material = write(&root.join("外景/人声.wav"));
    let mut project = project_with(&[&material]);
    collect(&mut project, &project_path).expect("收集素材");
    // 与界面一致：收集完把相对路径解析回绝对再算池（内存里始终是绝对）。
    project::resolve(&mut project, &root);

    let pool = project::pool(&project, Some(&project_path));
    assert_eq!(pool.len(), 1);
    assert!(pool[0].collected, "收集过的要标出来");
    assert_eq!(
        pool[0].bytes,
        std::fs::metadata(&material).ok().map(|meta| meta.len())
    );
    assert!(project::unreferenced(&project, &project_path).is_empty());
}

#[test]
fn a_failed_copy_does_not_leave_half_a_set() {
    let root = temp_dir("fail");
    let project_path = root.join("song.ngyproj");
    let good = write(&root.join("src/good.wav"));
    // 拿目录当素材：`std::fs::copy` 必然失败，模拟跨盘复制到一半出错。
    let bad = root.join("src/bad.wav");
    std::fs::create_dir_all(&bad).expect("造一个会复制失败的源");
    let mut project = project_with(&[&good, &bad]);

    let error = collect(&mut project, &project_path).expect_err("复制应当失败");
    assert!(
        error.to_string().contains("复制素材失败"),
        "报错不对：{error:#}"
    );
    assert!(
        !root.join("song.assets/good.wav").exists(),
        "失败前复制成功的那一份也要回滚"
    );
    assert_eq!(sources(&project), vec![good, bad], "工程仍是原来的绝对路径");
}
