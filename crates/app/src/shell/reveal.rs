//! 在系统的文件管理器里定位文件。三个平台各用各的入口，没有注册表参与。

use std::path::Path;

use anyhow::Context as _;

/// explorer 的 `/select,` 参数：开关和路径必须粘成一个参数，而引号**只能包住路径**。
///
/// 不能交给 `Command::arg` 去加引号：Rust 会把含空格的整个参数（连 `/select,`
/// 一起）用引号包起来，explorer 认不出开关，就直接退回「文档」目录 ——
/// 定位到的位置和真实文件分处两地。
#[cfg(windows)]
pub(super) fn select_arg(path: &Path) -> std::ffi::OsString {
    format!("/select,\"{}\"", path.display()).into()
}

/// Windows 打开所在文件夹并选中它，macOS 在 Finder 里显示，
/// Linux 交给 `xdg-open` 打开父目录。
pub fn reveal(path: &Path) -> anyhow::Result<()> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt as _;
        let mut command = std::process::Command::new("explorer");
        // `raw_arg` 原样拼接，引号才只落在路径上（见 `select_arg`）。
        command.raw_arg(select_arg(path));
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg("-R").arg(path);
        command
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path.parent().unwrap_or(path));
        command
    };
    command
        .spawn()
        .with_context(|| format!("打开文件管理器失败：{}", path.display()))?;
    Ok(())
}
