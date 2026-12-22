//! 在系统的文件管理器里定位工作区中的一个文件。

use crate::engine::external_diff::check_rel_path;
use crate::engine::launcher;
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
/// 最远退到 `root`。[`Reveal::Open`] 一定是文件夹：把文件交给 explorer 会用默认程序运行它。
pub fn reveal_target(root: &str, rel: &str) -> Result<Reveal> {
    check_rel_path(rel)?;
    // 逐段重组，把 git 给的 `/` 换成系统分隔符：explorer 不认正斜杠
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

/// 交给 `explorer.exe` 的命令行，必须原样传递（`raw_arg`）。
///
/// explorer 不按 C 运行库的规则拆参数：std 遇到空格会把 `/select,` 一起包进引号，
/// 路径里的逗号又会被当成下一个选项。所以自己只给路径加引号；Windows 路径里不可能有引号。
#[cfg(windows)]
pub fn explorer_arg(target: &Reveal) -> std::ffi::OsString {
    let (prefix, path) = match target {
        Reveal::Select(path) => ("/select,\"", path),
        Reveal::Open(path) => ("\"", path),
    };
    let mut arg = std::ffi::OsString::from(prefix);
    arg.push(path);
    arg.push("\"");
    arg
}

/// 在文件管理器里定位 `root` 下的 `rel`，立即返回。
pub fn reveal_in_file_manager(root: &str, rel: &str) -> Result<()> {
    let target = reveal_target(root, rel)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let arg = explorer_arg(&target);
        launcher::spawn_detached_with("explorer.exe", |command| {
            command.raw_arg(arg);
        })
    }
    #[cfg(target_os = "macos")]
    {
        launcher::spawn_detached_with("open", |command| {
            match &target {
                Reveal::Select(path) => command.arg("-R").arg(path),
                Reveal::Open(path) => command.arg(path),
            };
        })
    }
    // xdg-open 没有「选中」：打开所在的文件夹
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let folder = match &target {
            Reveal::Select(path) => path.parent().unwrap_or(path),
            Reveal::Open(path) => path,
        };
        launcher::spawn_detached_with("xdg-open", |command| {
            command.arg(folder);
        })
    }
}
