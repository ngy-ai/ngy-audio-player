//! 登记 / 取消登记 / 启动时维护，以及「现在登记到哪一步」的只读查询。
//!
//! 全部是幂等操作：重复执行只是把同一批键值再写一遍。

use std::path::{Path, PathBuf};

use anyhow::Context as _;

use super::plan::{APP_KEY, CAPABILITIES, PROG_ID, Status, delete_roots, extensions, plan};
use super::registry;

#[cfg(windows)]
pub fn notify_shell() {
    use std::ptr::null;

    use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    // 不通知的话，资源管理器会继续拿旧图标和旧关联，直到下次登录。
    // SAFETY: 只带一个事件号，不带任何数据指针。
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };
}

fn current_exe() -> anyhow::Result<std::path::PathBuf> {
    std::env::current_exe().context("取不到本程序的路径")
}

pub fn status() -> Status {
    if !registry::exists(CAPABILITIES) {
        return Status::Absent;
    }
    let exts = extensions();
    let defaults = exts.iter().filter(|ext| is_default(ext)).count();
    Status::Registered {
        defaults,
        total: exts.len(),
    }
}

/// 某个扩展名现在是不是真的由本程序打开。
///
/// 以系统解析结果为准，而不是只回读我们自己写的 `UserChoice`：哈希对不上、或者系统
/// 不认这条记录时，Windows 会静默忽略它——只看登记值会把「没设上」误报成「已默认」。
///
/// 判据优先用类型名（系统最终选中的那个 ProgId 的显示名）：它跟 exe 路径无关，
/// 程序被挪过位置、或者测试跑的是另一个二进制都不会误判。问不到时再退回比 exe 路径。
pub(super) fn is_default(ext: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ASSOCSTR_FRIENDLYDOCNAME;

    if let (Some(effective), Some(ours)) = (query(ext, ASSOCSTR_FRIENDLYDOCNAME), our_type_name()) {
        return effective == ours;
    }
    match (effective_executable(ext), registered_executable()) {
        (Some(effective), Some(registered)) => same_path(&effective, &registered),
        // 系统给不出可执行文件（没有关联）时，退回只看登记值。
        _ => user_choice_is_ours(ext),
    }
}

/// 问 shell 要一条关联字符串（类型名、可执行文件、图标……）。
///
/// 走的是资源管理器用的同一条解析链，而且每次都读实时状态（同一进程内改完注册表
/// 再问就能看到新值），所以可以拿来做「到底生效没有」的判据。
fn query(ext: &str, what: windows_sys::Win32::UI::Shell::ASSOCSTR) -> Option<String> {
    use windows_sys::Win32::UI::Shell::{ASSOCF_NONE, AssocQueryStringW};

    let assoc: Vec<u16> = format!(".{ext}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // 先问长度：路径可能很长，硬编码缓冲区会截断。
    let mut size = 0u32;
    // SAFETY: assoc 是以 NUL 结尾的宽字符串；这一趟只要长度，输出指针留空。
    let code = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            what,
            assoc.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if code < 0 || size == 0 {
        return None;
    }

    let mut buffer = vec![0u16; size as usize];
    // SAFETY: 缓冲区按系统刚报的长度分配；成功时写入的是 NUL 结尾的宽字符串。
    let code = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            what,
            assoc.as_ptr(),
            std::ptr::null(),
            buffer.as_mut_ptr(),
            &mut size,
        )
    };
    if code < 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]))
}

/// 某个扩展名现在实际由哪个可执行文件打开。
pub(super) fn effective_executable(ext: &str) -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::ASSOCSTR_EXECUTABLE;

    query(ext, ASSOCSTR_EXECUTABLE).map(PathBuf::from)
}

/// 本程序 ProgId 的显示名：登记时写进 `Software\Classes\<ProgId>` 默认值的那条。
fn our_type_name() -> Option<String> {
    registry::read(&format!("Software\\Classes\\{PROG_ID}"), None)
}

/// 登记时写进 `shell\open\command` 的 exe 路径。
///
/// 拿它而不是 `current_exe()` 来比：程序被挪走、或者这段代码跑在测试里时，
/// 关联指向的是「当初登记的那份」。
fn registered_executable() -> Option<PathBuf> {
    let command = registry::read(
        &format!("Software\\Classes\\{PROG_ID}\\shell\\open\\command"),
        None,
    )?;
    // 命令形如 `"C:\path\player.exe" "%1"`，取第一对引号里的内容。
    Some(PathBuf::from(command.split('"').nth(1)?))
}

/// 路径比较按 Windows 的习惯不区分大小写；只折叠 ASCII，够用且不会把不同路径判成同一个。
pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

/// 某个扩展名现在是不是由本程序打开。只读 `UserChoice`，从不写。
fn user_choice_is_ours(ext: &str) -> bool {
    let path = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.{ext}\\UserChoice"
    );
    registry::read(&path, Some("ProgId")).as_deref() == Some(PROG_ID)
}

pub fn register() -> anyhow::Result<()> {
    let exe = current_exe()?;
    for entry in plan(&exe) {
        registry::write(&entry)?;
    }
    notify_shell();
    Ok(())
}

pub fn unregister() -> anyhow::Result<()> {
    for root in delete_roots() {
        registry::delete_tree(&root);
    }
    registry::delete_value("Software\\RegisteredApplications", APP_KEY);
    // 打开方式列表里的登记逐个撤掉；键本身留着，别的程序还在用它。
    for ext in extensions() {
        registry::delete_value(
            &format!("Software\\Classes\\.{ext}\\OpenWithProgids"),
            PROG_ID,
        );
    }
    notify_shell();
    Ok(())
}

/// 启动时的「自动维护」：登记过就把整份登记幂等重写一遍。
///
/// 只在「登记过」时动手——那条键存在就等于用户表达过意愿。要维护的东西有两个：
/// 程序被挪过位置之后注册表里写死的 exe 路径（悬空的话双击文件什么都不会发生，
/// 比没登记更难查），以及被别的程序顺手删掉的 OpenWithProgids 条目。
pub fn maintain() -> anyhow::Result<()> {
    if !registry::exists(CAPABILITIES) {
        return Ok(());
    }
    register()
}
