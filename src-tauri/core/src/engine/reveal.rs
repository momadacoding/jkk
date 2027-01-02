//! 在系统的文件管理器里定位工作区中的一个文件。

use crate::engine::external_diff::check_rel_path;
use crate::error::{GitError, Result};
use std::path::{Path, PathBuf};

/// 文件管理器该做什么。
#[derive(Debug, PartialEq, Eq)]
pub enum Reveal {
    /// 打开上级文件夹并选中这一项
    Select(PathBuf),
    /// 直接打开这个文件夹
    Open(PathBuf),
}

/// 算出要定位的路径。`rel` 是相对 `root` 的路径，文件和文件夹都行。
///
/// 文件已经不在工作区时（删除的改动、旧提交里的文件），改为打开离它最近的、还在的文件夹，
/// 最远退到 `root`。[`Reveal::Open`] 一定是文件夹：用 shell 打开一个文件会运行它。
pub fn reveal_target(root: &str, rel: &str) -> Result<Reveal> {
    check_rel_path(rel)?;
    // 逐段重组，把 git 给的 `/` 换成系统分隔符：Windows 的 shell API 不认正斜杠
    let root: PathBuf = Path::new(root).components().collect();
    if !root.is_dir() {
        return Err(GitError::new(
            "reveal",
            format!("仓库目录不存在：{}", root.display()),
        ));
    }
    let mut target = root.clone();
    target.extend(Path::new(rel).components());
    // 不跟随链接：指向已失效目标的链接本身仍然可以选中
    if target.symlink_metadata().is_ok() {
        return Ok(Reveal::Select(target));
    }
    let folder = target
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(&root))
        .find(|dir| dir.is_dir())
        .map_or(root.clone(), Path::to_path_buf);
    Ok(Reveal::Open(folder))
}

/// macOS / Linux 上要启动的命令。不按平台条件编译，三个平台都能编译和测试到它。
///
/// macOS 一律用 `-R`（在 Finder 里选中，不打开）：`open Foo.app` 会运行这个程序，而
/// `Foo.app` 在文件系统上只是个文件夹，可能来自别人的仓库。xdg-open 没有「选中」，打开所在的文件夹。
pub fn unix_command(target: &Reveal, macos: bool) -> (&'static str, Vec<String>) {
    let text = |path: &Path| path.display().to_string();
    match target {
        Reveal::Select(path) | Reveal::Open(path) if macos => {
            ("open", vec!["-R".to_string(), text(path)])
        }
        Reveal::Select(path) => ("xdg-open", vec![text(path.parent().unwrap_or(path))]),
        Reveal::Open(path) => ("xdg-open", vec![text(path)]),
    }
}

/// 自定义命令里的 `explorer <文件夹>` 指的是哪个文件夹；不是这种写法时为 None。
///
/// 只认裸的程序名：写了 `C:\Windows\explorer.exe` 这样的完整路径，就是指定要用那一个。
#[cfg(windows)]
pub fn explorer_folder(program: &str, args: &[String], cwd: Option<&str>) -> Option<PathBuf> {
    let bare = ["explorer", "explorer.exe"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name));
    let [arg] = args else { return None };
    let arg = Path::new(arg);
    // `/e` 这类是 explorer 的开关，不是当前盘根下的文件夹；`//server/share` 算绝对路径，不受影响
    let switch = arg.has_root() && !arg.is_absolute();
    if !bare || arg.as_os_str().is_empty() || switch {
        return None;
    }
    let folder = std::path::absolute(Path::new(cwd.unwrap_or_default()).join(arg)).ok()?;
    // 逐段重组去掉末尾的斜杠。必须是文件夹：用 shell 打开一个文件会运行它
    folder.is_dir().then(|| folder.components().collect())
}

/// 用系统默认的文件管理器打开一个文件夹，不等窗口关闭。
#[cfg(windows)]
pub fn open_folder(folder: PathBuf) -> Result<()> {
    windows_shell::show(Reveal::Open(folder))
}

/// 在文件管理器里定位 `root` 下的 `rel`，不等窗口关闭。
pub fn reveal_in_file_manager(root: &str, rel: &str) -> Result<()> {
    let target = reveal_target(root, rel)?;
    #[cfg(windows)]
    {
        windows_shell::show(target)
    }
    #[cfg(not(windows))]
    {
        let (program, args) = unix_command(&target, cfg!(target_os = "macos"));
        crate::engine::launcher::spawn_detached(program, &args, None)
    }
}

/// 走 shell API 而不是启动 `explorer.exe /select,`：用户可能把默认文件管理器换成了
/// Directory Opus，它会接管这两个 API，却拦不住直接启动的 explorer.exe
/// （<https://resource.dopus.com/t/39248>）。没装替代品时打开的仍是资源管理器。
#[cfg(windows)]
#[allow(unsafe_code)] // shell 的「打开并选中」只有 Win32 C API，没有安全封装
mod windows_shell {
    use super::Reveal;
    use crate::error::{GitError, Result};
    use std::path::Path;
    use windows::core::HSTRING;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
        COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW, SEE_MASK_FLAG_NO_UI,
        SEE_MASK_IDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn failed(path: &Path, reason: impl std::fmt::Display) -> GitError {
        GitError::new(
            "reveal",
            format!("无法在文件管理器中打开 {}：{reason}", path.display()),
        )
    }

    /// 单开一个线程：这两个 API 要求 COM 单线程单元，而调用方在线程池上，
    /// 那里的线程可能已经按别的模式初始化过。
    pub fn show(target: Reveal) -> Result<()> {
        std::thread::spawn(move || {
            // SAFETY: 本线程刚创建，初始化与反初始化在同一线程成对调用
            let init =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            let result = match &target {
                Reveal::Select(path) => init
                    .ok()
                    .map_err(|e| failed(path, e))
                    .and_then(|()| select(path)),
                Reveal::Open(path) => init
                    .ok()
                    .map_err(|e| failed(path, e))
                    .and_then(|()| open(path)),
            };
            if init.is_ok() {
                // SAFETY: 与上面成功的 CoInitializeEx 配对
                unsafe { CoUninitialize() };
            }
            result
        })
        .join()
        .unwrap_or_else(|_| Err(GitError::new("reveal", "打开文件管理器的线程异常退出")))
    }

    /// 路径解析成的 shell 项目，离开作用域时释放。
    struct Item(*mut ITEMIDLIST);

    impl Item {
        fn parse(path: &Path) -> Result<Self> {
            let mut item = std::ptr::null_mut();
            // SAFETY: 传入的字符串在调用期间有效；`item` 由 Drop 释放
            unsafe { SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None) }
                .map_err(|e| failed(path, e))?;
            Ok(Self(item))
        }
    }

    impl Drop for Item {
        fn drop(&mut self) {
            // SAFETY: 指针来自成功的 SHParseDisplayName，只释放这一次
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) }
        }
    }

    fn select(path: &Path) -> Result<()> {
        let item = Item::parse(path)?;
        // 不列子项时，它打开这一项的上级文件夹并选中这一项
        // SAFETY: `item` 在调用期间有效
        unsafe { SHOpenFolderAndSelectItems(item.0, None, 0) }.map_err(|e| failed(path, e))
    }

    /// 必须传解析好的 ID list，不能传路径字符串：`tools` 文件夹旁边有 `tools.bat` 时，
    /// shell 会给字符串补扩展名，运行那个脚本而不是打开文件夹——而它可能来自别人的仓库。
    fn open(path: &Path) -> Result<()> {
        let item = Item::parse(path)?;
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            // NOASYNC：本线程马上就结束，不能让它把活留在后台；NO_UI：失败由我们报错，不弹系统框
            fMask: SEE_MASK_IDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            // 不指定动词：用户设的默认文件管理器登记在默认动词上，写死 "explore" 会绕过它
            nShow: SW_SHOWNORMAL.0,
            lpIDList: item.0 as *mut _,
            ..Default::default()
        };
        // SAFETY: `info` 和它指向的 `item` 在调用期间有效
        unsafe { ShellExecuteExW(&mut info) }.map_err(|e| failed(path, e))
    }
}
