//! 远程分支的检出、删除与探测，两个前端共用的入口。
//!
//! 实际动作在 [`crate::engine::branch`]；这里多一道能力检查：这些操作不走 `trait Vcs`，
//! SVN 混合仓库由每个函数第一行拦（第 69 条），不能只靠界面藏入口。

use crate::engine::branch;
use crate::engine::git_cli::run_git;
use crate::error::Result;

pub fn delete_remote_branch(path: &str, remote: &str, branch: &str) -> Result<()> {
    crate::vcs::require_capability(path, "远程分支", |c| c.remotes)?;
    // 护栏放在 push 之前：默认分支删掉就没了，不能等服务端心情好才挡
    branch::ensure_deletable_on_remote(path, remote, branch)?;
    branch::push_delete(path, remote, branch)
}

/// 只问让不让删，不删任何东西。见 [`branch::check_deletable_on_remote`]。
pub fn check_deletable(path: &str, remote: &str, branch: &str) -> Result<()> {
    crate::vcs::require_capability(path, "远程分支", |c| c.remotes)?;
    branch::check_deletable_on_remote(path, remote, branch)
}

/// 按 `origin/feat/x` 这种完整简称删除远程分支。
///
/// 侧边栏的远程分支那一栏拿到的就是这个形式，拆分放在后端做——远程名可以带
/// 斜杠，前端按第一个 `/` 去切会切错。
pub fn delete_remote_ref(path: &str, remote_branch: &str) -> Result<()> {
    // 下面的 delete_remote_branch 也会拦，这里先拦是为了连 split 那次读都不做
    crate::vcs::require_capability(path, "远程分支", |c| c.remotes)?;
    let (remote, branch) = branch::split_remote_ref(path, remote_branch)?;
    delete_remote_branch(path, &remote, &branch)
}

/// 检出一个远程分支，返回落地的本地分支名。
///
/// **不能直接 `git checkout origin/x`**——那会进游离 HEAD，界面上看着像切过去了，
/// 实际上此后的提交不属于任何分支。要建一条跟踪它的本地分支。
///
/// 同名本地分支已经存在时直接切过去，不去动它指向哪：那多半就是用户上次检出
/// 留下的分支，静默把它重置到远程会丢掉本地提交。
pub fn checkout_remote_branch(path: &str, remote_branch: &str) -> Result<String> {
    crate::vcs::require_capability(path, "远程分支", |c| c.remotes)?;
    crate::engine::repo::refuse_leaving_operation(path)?;
    let (local, exists) = branch::local_target_for(path, remote_branch)?;
    if exists {
        // `--`：见 `GitBackend::checkout`
        run_git(path, &["checkout", &local, "--"])?;
    } else {
        run_git(path, &["checkout", "-b", &local, "--track", remote_branch])?;
    }
    Ok(local)
}

/// 远程上还有没有这条分支，`None` 表示问不到。见 [`branch::probe_remote_branch`]。
///
/// 要连一次网，调用方不能放在界面线程上。
pub fn probe_remote_branch(path: &str, remote: &str, branch: &str) -> Result<Option<bool>> {
    crate::vcs::require_capability(path, "远程分支", |c| c.remotes)?;
    Ok(branch::probe_remote_branch(path, remote, branch))
}

/// 清掉本地过期的跟踪 ref，不走网络。见 [`branch::forget_gone_remote_branch`]。
pub fn forget_gone_remote_branch(path: &str, remote: &str, branch: &str) -> Result<()> {
    crate::vcs::require_capability(path, "远程分支", |c| c.remotes)?;
    branch::forget_gone_remote_branch(path, remote, branch);
    Ok(())
}
