//! 逻辑与能力检查都在 `engine::remote`，这里只转发。
use crate::engine::remote;
use crate::error::Result;

#[tauri::command(async)]
pub fn fetch(path: String, all: bool) -> Result<()> {
    remote::fetch(&path, all)
}

#[tauri::command(async)]
pub fn pull(path: String, rebase: bool) -> Result<()> {
    remote::pull(&path, rebase)
}

#[tauri::command(async)]
pub fn push(path: String, force: bool) -> Result<()> {
    remote::push(&path, force)
}

#[tauri::command(async)]
pub fn push_tag(path: String, name: String) -> Result<()> {
    remote::push_tag(&path, &name)
}

/// 停掉 `path` 上正在进行的 fetch / pull / push（工具栏的「停止」）。返回停了几个；没有在进行的是 0，
/// 不算错，前端据此让「停止」重新可点（点得太早，命令还没到后端）。
///
/// 被停下的那条命令自己以 `git_cancelled` 结束，报错和刷新由发起它的一方做，这里只置标志。
/// 不过能力检查：没有远程能力的仓库上，fetch / pull / push 在能力检查那一步就失败退出、注销了。
#[tauri::command(async)]
pub fn cancel_remote_ops(path: String) -> usize {
    crate::engine::git_remote::cancel(&path)
}

/// 后台自动 Fetch 的一次检查（前端每个标签每分钟调一次）。间隔来自应用设置。
#[tauri::command(async)]
pub fn auto_fetch(
    state: tauri::State<'_, crate::desktop::DesktopState>,
    path: String,
) -> Result<crate::engine::auto_fetch::AutoFetchStatus> {
    remote::auto_fetch(&path, state.auto_fetch_interval())
}
