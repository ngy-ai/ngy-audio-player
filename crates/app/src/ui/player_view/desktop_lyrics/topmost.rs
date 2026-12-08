//! 「总在最前」的运行时开关。
//!
//! gpui 只在建窗时用 `WindowKind::PopUp` 决定置顶（Windows 上等价于
//! `WS_EX_TOPMOST`），之后没有改的接口，这里直接叫系统改窗口的扩展样式。
//! `windows-sys` 早就在依赖树里（文件关联、窗口激活都在用），不算新增原生依赖。

/// 桌面歌词窗口的标题。找自己那块窗口时靠它 + 进程号定位。
pub(super) const WINDOW_TITLE: &str = "声波 · 桌面歌词";

#[cfg(windows)]
pub(super) fn apply_topmost(topmost: bool) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{FALSE, HWND, LPARAM, TRUE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    struct Target<'a> {
        title: &'a [u16],
        pid: u32,
        found: Option<HWND>,
    }

    unsafe extern "system" fn find_window(
        hwnd: HWND,
        lparam: LPARAM,
    ) -> windows_sys::Win32::Foundation::BOOL {
        // 回调只能拿到一个 isize，这里按约定还原成 `Target`。
        let target = unsafe { &mut *(lparam as *mut Target) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != target.pid {
            return TRUE;
        }
        let mut title = [0u16; 128];
        let len = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
        let len = len.max(0) as usize;
        if len > 0 && &title[..len] == target.title {
            target.found = Some(hwnd);
            return FALSE;
        }
        TRUE
    }

    let title: Vec<u16> = OsStr::new(WINDOW_TITLE).encode_wide().collect();
    let mut target = Target {
        title: &title,
        pid: std::process::id(),
        found: None,
    };
    unsafe {
        EnumWindows(Some(find_window), &mut target as *mut Target as LPARAM);
    }
    let Some(hwnd) = target.found else {
        return;
    };
    let after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    unsafe {
        SetWindowPos(
            hwnd,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// 其它平台先不改：PopUp 窗口的层级跟随各自的窗口管理器惯例。
#[cfg(not(windows))]
pub(super) fn apply_topmost(_topmost: bool) {}
