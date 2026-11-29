//! merge / rebase / cherry-pick / revert 停下之后的整体收尾：Continue 与 Abort（第 51 条）。
//!
//! 走哪条子命令按 libgit2 读到的**原始**状态选，不按前端传来的字符串：`repo_state` 把
//! `git am` 停下（`ApplyMailbox`）也报成 `rebase`，它的收尾是 `am --continue`。
//! 前端传来的 `expected` 只用来核对「用户点按钮时看到的还是不是现在这个操作」。

use crate::engine::git_cli::run_git_env;
use crate::engine::{repo, svn_journal, svn_lock};
use crate::error::{GitError, Result};
use git2::{Repository, RepositoryState as S};
use serde::Serialize;

/// 收尾用哪个子命令。`None`：没有可收尾的操作（干净、bisect）。
fn subcommand(state: S) -> Option<&'static str> {
    Some(match state {
        S::Merge => "merge",
        S::Rebase | S::RebaseInteractive | S::RebaseMerge | S::ApplyMailboxOrRebase => "rebase",
        S::ApplyMailbox => "am",
        S::CherryPick | S::CherryPickSequence => "cherry-pick",
        S::Revert | S::RevertSequence => "revert",
        S::Clean | S::Bisect => return None,
    })
}

/// 两个按钮共用的前置检查，通过时返回要执行的子命令。
///
/// - SVN 同步进行中拒绝（spec §5.1）。
/// - SVN 的更新 / 交付流程没收尾（journal 还在）时拒绝：它可能正停在自己发起的 rebase 上，
///   收尾要核对 journal、放回 WIP，归 SVN 横幅里的「继续 / 放弃」。用 `is_file` 判断：linked
///   worktree 里 `.git` 是文件，拼出来的路径不存在，正好算没有。坏掉的 journal 也是文件，同样拒绝。
/// - 状态和前端看到的不一致时拒绝，不猜用户想收尾的是哪一个。
fn precheck(path: &str, expected: &str) -> Result<&'static str> {
    svn_lock::assert_not_syncing(path)?;
    if svn_journal::journal_path(path).is_file() {
        return Err(GitError::new(
            "svn_sync_unfinished",
            "上次 SVN 更新或交付还没有收尾，请用上方 SVN 横幅里的「继续」或「放弃」处理",
        ));
    }
    let now = repo::state(path)?;
    if now == "normal" {
        return Err(GitError::new(
            "no_operation",
            "仓库没有进行中的 merge / rebase / cherry-pick / revert，请刷新",
        ));
    }
    if now != expected {
        return Err(GitError::new(
            "operation_changed",
            format!("仓库状态已变化（现在是 {now}），请刷新后再操作"),
        ));
    }
    let state = Repository::open(path)?.state();
    subcommand(state).ok_or_else(|| GitError::new("no_operation", "没有可收尾的操作，请刷新"))
}

/// Continue 的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ContinueOutcome {
    /// 操作走完了，或者还在进行但没有冲突（例如 rebase 停在 `edit` 上）
    Done,
    /// rebase / 一次处理多个提交时，接着处理下一个又撞上了冲突。这是正常的流程，不是失败：
    /// git 以非 0 退出，但不能把它的英文原文当错误报给用户
    Stopped { conflicts: usize },
}

/// 冲突条目数；没有冲突是 0。
fn conflict_count(path: &str) -> Result<usize> {
    let index = Repository::open(path)?.index()?;
    if !index.has_conflicts() {
        return Ok(0);
    }
    let n = index.conflicts()?.count();
    Ok(n)
}

/// `git <op> --continue`。
///
/// - 还有冲突时先拒绝：git 也会拒绝，但只给英文原文。
/// - `GIT_EDITOR=true`：merge / rebase 的 `--continue` 会起编辑器确认提交说明。界面里没有终端，
///   起了就挂住；`true` 原样接受 git 给的说明。环境变量优先于 `core.editor`。
/// - git 失败之后重新看一眼：操作还在、又有了冲突，说明是停在了下一个冲突上（[`ContinueOutcome::Stopped`]）。
///   其余失败（hook 拒绝、cherry-pick 结果为空……）照常报错。
pub fn continue_operation(path: &str, expected: &str) -> Result<ContinueOutcome> {
    let op = precheck(path, expected)?;
    let n = conflict_count(path)?;
    if n > 0 {
        return Err(GitError::new(
            "unresolved_conflicts",
            format!("还有 {n} 个冲突文件未解决，解决并暂存之后才能继续"),
        ));
    }
    match run_git_env(path, &[op, "--continue"], &[("GIT_EDITOR", "true")]) {
        Ok(_) => Ok(ContinueOutcome::Done),
        Err(e) => {
            let still = repo::state(path).map(|s| s != "normal").unwrap_or(false);
            match conflict_count(path) {
                Ok(conflicts) if still && conflicts > 0 => {
                    Ok(ContinueOutcome::Stopped { conflicts })
                }
                _ => Err(e),
            }
        }
    }
}

/// `git <op> --abort`：HEAD、index、工作区回到操作开始之前，已经解决的冲突一并丢掉。
/// 前端负责二次确认。有冲突也照样能放弃，不检查。
pub fn abort_operation(path: &str, expected: &str) -> Result<()> {
    let op = precheck(path, expected)?;
    run_git_env(path, &[op, "--abort"], &[("GIT_EDITOR", "true")])?;
    Ok(())
}
