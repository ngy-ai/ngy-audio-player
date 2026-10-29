//! 「直接设为默认」：绕过系统设置，自己写带哈希的 `UserChoice`。
//!
//! 这是唯一会碰 `UserChoice` 的地方（见 `docs/adr/0008-*.md`）：只在用户明确点了
//! 「直接设为默认」时调用，失败也只是一个扩展名没设上，不影响已经登记的部分。

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;

use super::associate::{effective_executable, is_default, notify_shell, register};
use super::plan::{APP_KEY, CAPABILITIES, PROG_ID, extensions};
use super::registry;
use super::user_choice::{ForceReport, hash_input, timestamp_hex, user_choice_hash};

/// 当前用户的 SID 字符串（小写）。它参与哈希，取错了整条记录就会被系统判废。
fn current_sid() -> anyhow::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: 只读当前进程的令牌；句柄用完就关。
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        anyhow::bail!("拿不到进程令牌");
    }
    let mut size = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut size) };
    let mut buffer = vec![0u8; size as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    };
    unsafe { CloseHandle(token) };
    if ok == 0 {
        anyhow::bail!("读不到令牌里的用户信息");
    }

    // SAFETY: 调用成功时 buffer 就是一个 TOKEN_USER，布局由系统保证。
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    let mut raw: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut raw) } == 0 {
        anyhow::bail!("SID 转字符串失败");
    }
    let mut len = 0usize;
    // SAFETY: 系统返回的是 NUL 结尾的宽字符串，先量长度再拷贝。
    while unsafe { *raw.add(len) } != 0 {
        len += 1;
    }
    let sid = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(raw, len)) };
    unsafe { LocalFree(raw.cast()) };
    Ok(sid.to_lowercase())
}

/// 写一条「用户已经选过」的记录。系统会在下一次解析关联时校验 `Hash`，
/// 对不上就忽略并删掉它 —— 所以这两个值必须在同一分钟内一起写下去。
fn write_user_choice(ext: &str, sid: &str, timestamp: &str) -> anyhow::Result<()> {
    let path = user_choice_key(ext);
    let hash = user_choice_hash(&hash_input(ext, sid, timestamp));
    match write_choice_values(&path, &hash) {
        Ok(()) => Ok(()),
        Err(_) => {
            // 有些扩展名的 UserChoice 键带一条「拒绝写入」的 ACE —— 那是系统给默认程序
            // 上的锁。整条删掉再建（用户对自己名下这个键有删除权），等价于 SetUserFTA 的做法。
            registry::delete_tree(&path);
            write_choice_values(&path, &hash)
        }
    }
}

fn write_choice_values(path: &str, hash: &str) -> anyhow::Result<()> {
    let key = registry::create(path)?;
    // 先 ProgId 后 Hash：顺序反了偶尔不生效（SetUserFTA 的经验）。
    let result = registry::set_string(key, "ProgId", PROG_ID)
        .and_then(|()| registry::set_string(key, "Hash", hash));
    registry::close(key);
    result
}

/// 跳过系统设置，把全部格式直接写成默认。
pub fn force_defaults() -> anyhow::Result<ForceReport> {
    if !registry::exists(CAPABILITIES) {
        register()?;
    }
    let sid = current_sid()?;

    // 哈希只精确到分钟：离整分太近就等一下，免得「算的时候是这一分钟、写完是下一分钟」。
    // 最多等 1 秒，界面期间会卡一下 —— 比写出一批系统永远不认的记录好。
    let seconds_into_minute = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() % 60)
        .unwrap_or(0);
    if seconds_into_minute >= 59 {
        std::thread::sleep(std::time::Duration::from_secs(60 - seconds_into_minute));
    }
    let timestamp = timestamp_hex(SystemTime::now());

    let mut applied = 0usize;
    let mut failures = Vec::new();
    for ext in extensions() {
        // 写之前先记一笔：这个格式本来有没有能用它打开的程序。
        let was_unusable = points_nowhere(ext);
        if let Err(error) = write_user_choice(ext, &sid, &timestamp) {
            failures.push(format!(".{ext}：{error}"));
            continue;
        }
        // 写进去不等于生效：Hash 对不上、或者系统就是不肯用这条记录时，Windows 会
        // 静默忽略它（表现就是「提示全部设置成功，图标一个没变」）。所以要当场问一次系统，
        // 只有解析结果真的指向本程序才算数。
        if adopt(ext, was_unusable) {
            applied += 1;
        } else {
            failures.push(format!(".{ext}：系统没有采用这条记录"));
        }
    }
    notify_shell();
    Ok(ForceReport { applied, failures })
}

/// 让系统真的用上刚写的那条记录；成功返回 `true`。
///
/// 只写 `UserChoice` 有时不够：Win11 24H2 之后一些扩展名还多一条 `UserChoiceLatest`
/// （在「默认应用」页里选过一次就会留下），它比 `UserChoice` 优先，会把我们的记录盖住。
/// 清掉它的前提是「这个格式本来就没人能用」（系统只会弹「选取应用」）——那种记录清掉
/// 没有损失；清完确认换成了我们才保留这一刀，没换成原样写回去。
///
/// 系统不认我们的记录时要把记录撤掉：留一条系统判废的 `UserChoice` 会盖住原来的默认
/// 程序，双击变成每次弹「选取应用」，比不改还糟。
fn adopt(ext: &str, was_unusable: bool) -> bool {
    if is_default(ext) {
        return true;
    }
    if was_unusable && let Some(shadow) = take_latest(ext) {
        if is_default(ext) {
            return true;
        }
        put_latest_back(&shadow);
    }
    registry::delete_tree(&user_choice_key(ext));
    false
}

fn user_choice_key(ext: &str) -> String {
    format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.{ext}\\UserChoice")
}

/// 系统对这个扩展名现在是不是根本给不出能用的程序（只会弹「选取应用」）。
fn points_nowhere(ext: &str) -> bool {
    match effective_executable(ext) {
        None => true,
        Some(path) => path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("OpenWith.exe")),
    }
}

/// `UserChoiceLatest` 里那条记录的原样内容，删之前留一份，确认没用得着再写回去。
struct LatestShadow {
    key: String,
    hash: Option<String>,
    progid: Option<String>,
}

fn latest_key(ext: &str) -> String {
    format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.{ext}\\UserChoiceLatest"
    )
}

fn take_latest(ext: &str) -> Option<LatestShadow> {
    let key = latest_key(ext);
    if !registry::exists(&key) {
        return None;
    }
    let shadow = LatestShadow {
        hash: registry::read(&key, Some("Hash")),
        progid: registry::read(&format!("{key}\\ProgId"), Some("ProgId")),
        key,
    };
    registry::delete_tree(&shadow.key);
    Some(shadow)
}

fn put_latest_back(shadow: &LatestShadow) {
    // 尽力还原：还原失败也不影响主流程，只是这个扩展名保持没设上。
    if let Some(hash) = &shadow.hash
        && let Ok(key) = registry::create(&shadow.key)
    {
        let _ = registry::set_string(key, "Hash", hash);
        registry::close(key);
    }
    if let Some(progid) = &shadow.progid
        && let Ok(key) = registry::create(&format!("{}\\ProgId", shadow.key))
    {
        let _ = registry::set_string(key, "ProgId", progid);
        registry::close(key);
    }
}

/// 打开系统的「默认应用」页，并尽量直接落在声波那一页。
///
/// 参数取 `RegisteredApplications` 的键名：Windows 11 上会直接进到本应用页，
/// 那里有一个按钮覆盖全部已登记类型。落空时也只是停在默认应用首页，不影响使用。
pub fn open_settings() -> anyhow::Result<()> {
    let uri = format!("ms-settings:defaultapps?registeredAppUser={APP_KEY}");
    shell_execute(&uri).with_context(|| format!("打开系统设置失败：{uri}"))
}

fn shell_execute(target: &str) -> anyhow::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 各指针都指向 NUL 结尾的 UTF-16 字符串；返回值按约定 > 32 才算成功。
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if (result as isize) <= 32 {
        anyhow::bail!("ShellExecuteW 返回 {}", result as isize);
    }
    Ok(())
}
