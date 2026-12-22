//! 窗口都没开出来时的报错。

/// 告诉用户出了什么错，然后以非 0 退出码结束进程。
///
/// 这时没有窗口可以显示错误，release 版也没有控制台；应用又只在窗口关闭时退出，
/// 不主动结束就会留下一个看不见的进程。
pub fn exit_with_error(message: &str) -> ! {
    show(message);
    std::process::exit(1)
}

#[cfg(windows)]
#[allow(unsafe_code)] // 系统消息框只有 Win32 C API；为这一个函数不值得加 crate
fn show(message: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            owner: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    const MB_ICONERROR: u32 = 0x10;

    let text = wide(message);
    let caption = wide("jkk");
    // SAFETY: 两个字符串都以 NUL 结尾，并且活到调用返回；owner 允许为空
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn show(message: &str) {
    use std::io::Write as _;
    // stderr 写不出去也没有别的地方可报
    let _ = writeln!(std::io::stderr(), "{message}");
}

/// 以 NUL 结尾的 UTF-16。中间的 NUL 会让系统提前截断，换成空格。
#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.replace('\0', " ").encode_utf16().chain([0]).collect()
}

#[cfg(all(test, windows))]
mod tests {
    use super::wide;

    #[test]
    fn wide_has_exactly_one_nul_at_the_end() {
        for s in ["", "打不开窗口", "a\0b"] {
            let w = wide(s);
            assert_eq!(w.iter().position(|&c| c == 0), Some(w.len() - 1), "{s:?}");
        }
    }
}
