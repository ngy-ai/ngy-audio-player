//! 试听 / 导出用的路径与文件名：都是纯函数，不碰文件系统。

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use ngy_audio_engine::meta::TrackMeta;

/// 临时 WAV 的路径：进程号 + 时间戳，避免两次试听互相覆盖。
pub(super) fn temp_preview_path() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "ngy-spectral-preview-{}-{stamp}.wav",
        std::process::id()
    ))
}

/// 导出框里的默认文件名。Windows 不允许的字符一律换成下划线。
pub(super) fn file_stem(track: &TrackMeta) -> String {
    let raw = if track.title.is_empty() {
        track
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("track")
            .to_string()
    } else {
        track.title.clone()
    };
    raw.chars()
        .map(|character| {
            if matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            ) {
                '_'
            } else {
                character
            }
        })
        .collect()
}
