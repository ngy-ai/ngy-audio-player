//! 导出文件名与目标格式：保存框给的东西不能全信。

use std::path::PathBuf;

use ngy_audio_engine::export::ExportFormat;

/// 保存框给的路径 → 目标格式。扩展名认不出来就当 WAV，并补上 `.wav`。
pub(super) fn normalize_target(path: PathBuf) -> (PathBuf, ExportFormat) {
    let known = path
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| {
            ExportFormat::ALL
                .into_iter()
                .find(|format| format.extension().eq_ignore_ascii_case(extension))
        });
    match known {
        Some(format) => (path, format),
        None => {
            let format = ExportFormat::Wav;
            (path.with_extension(format.extension()), format)
        }
    }
}

/// 默认文件名用工程名，替掉 Windows 不认的字符。
pub(super) fn safe_name(name: &str) -> String {
    let trimmed = name.trim();
    let raw = if trimmed.is_empty() {
        "工程"
    } else {
        trimmed
    };
    raw.chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect()
}
