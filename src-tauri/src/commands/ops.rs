use crate::engine::{commit_ops, remote_branch};
use crate::error::Result;

/// 丢弃会对每个文件做什么，只读。确认框按它写，不按列表里的状态猜。
#[tauri::command(async)]
pub fn discard_plan(
    path: String,
    paths: Vec<String>,
    staged: bool,
) -> Result<crate::engine::ops::DiscardPlan> {
    crate::engine::ops::discard_plan(&path, &paths, staged)
}

/// 丢弃改动。分类逻辑在 `engine::ops::discard`。
#[tauri::command(async)]
pub fn discard(path: String, paths: Vec<String>, staged: bool) -> Result<()> {
    crate::vcs::backend_for(&path)?.discard(&paths, staged)
}

#[tauri::command(async)]
pub fn create_branch(path: String, name: String, start_point: Option<String>) -> Result<()> {
    crate::vcs::backend_for(&path)?.create_branch(&name, start_point.as_deref())
}

#[tauri::command(async)]
pub fn delete_branch(path: String, name: String) -> Result<()> {
    crate::vcs::backend_for(&path)?.delete_branch(&name)
}

/// 删除分支前的确认框要显示的信息：对应的远程分支、还有多少提交没合并进来。
///
/// `merged_heads`（JS 侧 `mergedHeads`）是这个分支已合并 PR 的合并点，只作 squash
/// 识别的候选，见 [`crate::engine::branch::delete_info_with_merged_heads`]。
/// 可选：没有 PR 信息（gh 不可用、非 GitHub 仓库）时前端不传。
#[tauri::command(async)]
pub fn branch_delete_info(
    path: String,
    name: String,
    merged_heads: Option<Vec<String>>,
) -> Result<crate::engine::branch::DeleteInfo> {
    crate::engine::branch::delete_info_with_merged_heads(
        &path,
        &name,
        merged_heads.as_deref().unwrap_or_default(),
    )
}

/// 只跑护栏、不删任何东西：删除序列的第一步不可撤销时，先用它确认后面不会被**护栏**拒绝。
/// push 自身的失败（断网、鉴权）它防不了；远程上分支已经不在则算成功，见
/// [`crate::engine::branch::push_delete`]。
///
/// 删除顺序是 worktree → 远程 → 本地分支。`git remote add` 接上的远程没有本地的
/// `origin/HEAD`，弹框勾选框不会灰掉，到远程那一步才被护栏拒绝的话 worktree 已经没了。
/// 答案留给紧接着的 [`delete_remote_branch`]，不多连一次网。
#[tauri::command(async)]
pub fn check_remote_deletable(path: String, remote: String, branch: String) -> Result<()> {
    crate::engine::branch::check_deletable_on_remote(&path, &remote, &branch)
}

/// 用户表明要删远程时调：后台先问好远程默认分支，点确认时护栏直接复用。
///
/// 这趟查询是一次完整的 SSH 握手，放在用户读弹框的那几秒里做，删除时就只剩
/// push 一次连接。只读，失败不报——失败不留痕，护栏到时会自己问，见
/// [`crate::engine::remote_head_cache`]。
///
/// 放到独立线程、命令立刻返回：调用方不等结果，而 `run_git` 没有超时，半开连接下这次
/// 查询可能永远不返回，不能让它占住 tokio 工作线程，那会拖慢所有其他命令。
#[tauri::command(async)]
pub fn prefetch_remote_default(path: String, remote: String) {
    std::thread::spawn(move || {
        crate::engine::branch::prefetch_remote_default(&path, &remote);
    });
}

/// 用户勾上「顺便删远程」时调：远程上还有没有这条分支（`null` 表示问不到）。
/// 顺带替护栏预取默认分支，见 [`crate::engine::branch::probe_remote_branch`]。
///
/// 要把答案交回前端，所以不能像预取那样立刻返回。写成 `async fn`、查询放进
/// `spawn_blocking`：`run_git` 没有超时，卡住时只占阻塞线程池的一个线程，不占 tokio 工作线程。
#[tauri::command(async)]
pub async fn probe_remote_branch(
    path: String,
    remote: String,
    branch: String,
) -> Result<Option<bool>> {
    tauri::async_runtime::spawn_blocking(move || {
        remote_branch::probe_remote_branch(&path, &remote, &branch)
    })
    .await
    .unwrap_or_else(|e| {
        // 线程 panic 了：当成问不到，界面不据此下结论；记下来，免得和断网分不清
        log::warn!("探测远程分支的线程异常退出: {e}");
        Ok(None)
    })
}

/// 删除弹框在探测答了「远程上已经没有」、且用户确认的删除做完之后调：清掉本地过期的
/// 跟踪 ref。只读本地配置、不走网络，见 [`crate::engine::branch::forget_gone_remote_branch`]。
#[tauri::command(async)]
pub fn forget_gone_remote_branch(path: String, remote: String, branch: String) -> Result<()> {
    remote_branch::forget_gone_remote_branch(&path, &remote, &branch)
}

/// 同 [`prefetch_remote_default`]，按侧边栏给的 `origin/feat/x` 形式定位远程。
#[tauri::command(async)]
pub fn prefetch_remote_default_for_ref(path: String, remote_branch: String) {
    std::thread::spawn(move || {
        crate::engine::branch::prefetch_remote_default_for_ref(&path, &remote_branch);
    });
}

#[tauri::command(async)]
pub fn rename_branch(path: String, old: String, new: String) -> Result<()> {
    crate::vcs::backend_for(&path)?.rename_branch(&old, &new)
}

#[tauri::command(async)]
pub fn checkout(path: String, rev: String) -> Result<()> {
    crate::vcs::backend_for(&path)?.checkout(&rev)
}

#[tauri::command(async)]
pub fn delete_remote_branch(path: String, remote: String, branch: String) -> Result<()> {
    remote_branch::delete_remote_branch(&path, &remote, &branch)
}

/// 参数是侧边栏给的 `origin/feat/x`，拆分在引擎里做。
#[tauri::command(async)]
pub fn delete_remote_ref(path: String, remote_branch: String) -> Result<()> {
    remote_branch::delete_remote_ref(&path, &remote_branch)
}

/// 返回落地的本地分支名。
#[tauri::command(async)]
pub fn checkout_remote_branch(path: String, remote_branch: String) -> Result<String> {
    remote_branch::checkout_remote_branch(&path, &remote_branch)
}

#[tauri::command(async)]
pub fn create_tag(path: String, name: String, rev: String) -> Result<()> {
    commit_ops::create_tag(&path, &name, &rev)
}

#[tauri::command(async)]
pub fn cherry_pick(path: String, rev: String) -> Result<()> {
    commit_ops::cherry_pick(&path, &rev)
}

#[tauri::command(async)]
pub fn revert(path: String, rev: String) -> Result<()> {
    commit_ops::revert(&path, &rev)
}

#[tauri::command(async)]
pub fn save_patch(path: String, rev: String, out: String) -> Result<()> {
    commit_ops::save_patch(&path, &rev, &out)
}

/// Stage / Unstage 只写 index，前端随后自己就地刷新。登记成「自己写的」，
/// 监听就不再为这次 index 变化补发一整轮刷新（`commands::watch::OwnIndexWrite`）。
#[tauri::command(async)]
pub fn stage(path: String, paths: Vec<String>) -> Result<()> {
    let _own = crate::commands::watch::OwnIndexWrite::begin(&path);
    crate::vcs::backend_for(&path)?.stage(&paths)
}

#[tauri::command(async)]
pub fn unstage(path: String, paths: Vec<String>) -> Result<()> {
    let _own = crate::commands::watch::OwnIndexWrite::begin(&path);
    crate::vcs::backend_for(&path)?.unstage(&paths)
}

#[tauri::command(async)]
pub fn commit(path: String, message: String, amend: bool) -> Result<()> {
    crate::vcs::backend_for(&path)?.commit(&message, amend)
}
