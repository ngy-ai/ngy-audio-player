//! 构建收尾：图标进 exe，内置 ffmpeg 进产物目录。
//!
//! GPUI 在 Windows 上只从 exe 的资源 ID 1 读窗口 / 任务栏图标，
//! 运行时 `WindowOptions::icon` 在那里不生效，所以必须走资源文件。
//!
//! 发布包还要带一份 ffmpeg（见 `docs/adr/0001-bundle-lgpl-ffmpeg.md`）：
//! `cargo build --release` 之后它就躺在 exe 旁边，运行时优先用它。

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    embed_icon();
    bundle_ffmpeg();
}

fn embed_icon() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    embed_resource::compile(
        "assets/app.rc",
        embed_resource::ParamsIncludeDirs(["assets"]),
    )
    .manifest_optional()
    .expect("编译 Windows 图标资源失败");
}

/// 把 `vendor/ffmpeg/<平台>/` 里的二进制复制到 exe 同目录。
///
/// 只在 release 构建做：debug 每次改动都会重跑，复制上百 MB 纯属浪费，而且开发期
/// 运行时本来就保留了 PATH 兜底。复制失败（比如播放器正在用这份 ffmpeg）只警告，
/// 不让构建失败——产物少一份二进制是可感知的，构建被打断则不可接受。
fn bundle_ffmpeg() {
    if std::env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }

    let Some(source) = vendor_dir() else {
        println!("cargo:warning=定位不到 vendor 目录，跳过内置 ffmpeg");
        return;
    };
    println!("cargo:rerun-if-changed={}", source.display());

    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let exe = if windows { "ffmpeg.exe" } else { "ffmpeg" };
    let probe = if windows { "ffprobe.exe" } else { "ffprobe" };

    if pick(&source, exe).is_none() {
        println!(
            "cargo:warning=没有内置 ffmpeg（{} 不存在）。发布包会退回用用户机器上的 ffmpeg，\
             先跑 scripts/fetch-ffmpeg.ps1 准备一份。",
            source.display()
        );
        return;
    }

    let Some(dest) = profile_dir() else {
        println!("cargo:warning=定位不到 target 的 profile 目录，跳过内置 ffmpeg");
        return;
    };

    for name in [exe, probe] {
        let Some(from) = pick(&source, name) else {
            continue;
        };
        match std::fs::copy(&from, dest.join(name)) {
            Ok(_) => {}
            Err(error) => println!(
                "cargo:warning=复制 {} 到 {} 失败：{error}",
                from.display(),
                dest.display()
            ),
        }
    }

    // LGPL 要求分发时随附许可文本与源码获取方式；目录里有就一起搬过去。
    copy_licenses(&source, &dest);
}

/// `vendor/ffmpeg/<target-os>-<target-arch>/`。
fn vendor_dir() -> Option<PathBuf> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").ok()?);
    // crates/app -> crates -> 仓库根
    let repo = manifest.parent()?.parent()?;
    let platform = format!(
        "{}-{}",
        std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default(),
        std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default()
    );
    Some(repo.join("vendor").join("ffmpeg").join(platform))
}

/// 产物目录：`OUT_DIR` 是 `<target>/<profile>/build/<pkg>-<hash>/out`。
fn profile_dir() -> Option<PathBuf> {
    let out = PathBuf::from(std::env::var("OUT_DIR").ok()?);
    out.ancestors().nth(3).map(Path::to_path_buf)
}

/// 按文件名找，大小写不敏感（解压出来的包里大小写不一定规整）。
fn pick(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .is_some_and(|file| file.eq_ignore_ascii_case(name))
        })
}

fn copy_licenses(source: &Path, dest: &Path) {
    let Ok(entries) = std::fs::read_dir(source) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let upper = name.to_ascii_uppercase();
        let license = ["LICENSE", "COPYING", "SOURCE"]
            .iter()
            .any(|prefix| upper.starts_with(prefix));
        if license && let Err(error) = std::fs::copy(&path, dest.join(name)) {
            println!("cargo:warning=复制许可文本 {name} 失败：{error}");
        }
    }
}
