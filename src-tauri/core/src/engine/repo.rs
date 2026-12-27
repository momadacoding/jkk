use crate::error::{GitError, Result};
use git2::Repository;
use serde::Serialize;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    pub path: String,
    /// 给人看的分支名（游离时是 "HEAD"）。
    pub head: String,
    /// HEAD 解析出的完整 oid。工作区伪行靠它挂到图上。
    pub head_hash: String,
    /// HEAD 的父提交，顺序同 git（第一个是提交 / 合并前的 HEAD）。根提交为空。
    /// 前端据此认出「叠在原来 HEAD 上的单父新提交」，本应用提交后不必再跑 SVN 第二档
    /// （`svnSync.ts` 的 `isPlainCommitOn`、`repoStore.ts` 的 `noteOwnCommit`）。
    pub head_parents: Vec<String>,
}

/// HEAD 指向的分支还没有任何提交（`git init` 之后、`git switch --orphan` 之后）时返回分支名。
///
/// 只认 libgit2 的 `UnbornBranch`：它只在「HEAD 是符号引用、且目标 ref 查不到」时才报
/// （libgit2 1.9.6 `repository.c` 的 `git_repository_head`）。ref 文件乱码这类损坏报的是
/// 别的错误，照旧抛出——把「读不出 HEAD」当空仓库，丢弃改动删过用户文件
/// （`plans/2026-09-12-vcs-abstraction-phase0-decisions.md`）。
///
/// 与 `ops.rs` 的 `head_is_unborn` 是两套判定：那边是写路径，走 git CLI；这里是读路径，
/// 与它读 HEAD 用的 libgit2 保持一致（AGENTS.md §6.2：两侧行为不互相推断）。
pub(crate) fn unborn_branch(repo: &Repository) -> Result<Option<String>> {
    match repo.head() {
        Ok(_) => Ok(None),
        Err(e) if e.code() == git2::ErrorCode::UnbornBranch => Ok(Some(unborn_name(repo)?)),
        Err(e) => Err(e.into()),
    }
}

/// HEAD 指着的那个还不存在的分支名，去掉 `refs/heads/`。
fn unborn_name(repo: &Repository) -> Result<String> {
    let head = repo.find_reference("HEAD")?;
    let target = head.symbolic_target().unwrap_or("HEAD");
    Ok(target
        .strip_prefix("refs/heads/")
        .unwrap_or(target)
        .to_string())
}

pub fn open(path: &str) -> Result<RepoInfo> {
    let repo = Repository::open(path)
        .map_err(|_| GitError::new("not_repo", format!("{} is not a git repository", path)))?;
    let head = match repo.head() {
        Ok(h) => h,
        // 还没有提交：给出分支名，oid 和父提交留空。前端按 headHash 为空处理
        // （不插工作区伪行、图上给空态提示、不许 Amend）
        Err(e) if e.code() == git2::ErrorCode::UnbornBranch => {
            return Ok(RepoInfo {
                path: path.to_string(),
                head: unborn_name(&repo)?,
                head_hash: String::new(),
                head_parents: Vec::new(),
            })
        }
        Err(e) => return Err(e.into()),
    };
    let head_name = head.shorthand().unwrap_or("HEAD").to_string();
    // 符号引用要 resolve 之后才有 target
    let head_oid = head.resolve().ok().and_then(|r| r.target());
    let head_hash = head_oid.map(|oid| oid.to_string()).unwrap_or_default();
    // 读不出来按空：前端拿空列表一律当「要校验」，只是少省一次
    let head_parents = head_oid
        .and_then(|oid| repo.find_commit(oid).ok())
        .map(|c| c.parent_ids().map(|p| p.to_string()).collect())
        .unwrap_or_default();
    Ok(RepoInfo {
        path: path.to_string(),
        head: head_name,
        head_hash,
        head_parents,
    })
}

/// 提交前的读取（第 74 条）：返回 `git commit` 需要追加的参数。
///
/// - index 里还有冲突：直接拒绝。git 自己也会拒，但只给英文原文，用户看不出还剩几个
/// - 停在**单个** cherry-pick / revert 中间：追加 `--allow-empty`。冲突解决成与 HEAD 相同时
///   裸 `git commit` 报 nothing to commit，操作一直停着，界面上又没有别的出口。
///   merge 不需要：合并提交本身就允许树与 HEAD 相同。一次挑多个（sequencer）时不加：
///   提交只了结当前这一个，结果为空的那一个该 `--skip`，不替用户记空提交
///
/// 不在任何操作中间时什么都不加——平时什么都没暂存就不该凭空生成空提交。
///
/// `amend` 时 merge / cherry-pick / revert 进行中一律拒绝。前两种 git 自己也拒（英文）；
/// revert 实测 git **不拒**，会把上一个提交改写成 revert 的结果并结束 revert，改错了提交。
/// rebase 不拦：停在 edit 上 amend 正是它的用法。
///
/// 冲突检查只是提前给个中文说法，判断不了就交给 git：libgit2 读不了的 index
/// （split index 等）时跳过，git 自己照样会拒绝未解决的冲突。
pub fn commit_extra_args(path: &str, amend: bool) -> Result<&'static [&'static str]> {
    use git2::RepositoryState as S;
    if let Ok(paths) = crate::engine::git_read::unmerged_paths(path) {
        if !paths.is_empty() {
            return Err(GitError::new(
                "commit_unresolved_conflicts",
                format!(
                    "还有 {} 个冲突文件未解决，解决并暂存之后才能提交",
                    paths.len()
                ),
            ));
        }
    }
    let Ok(repo) = Repository::open(path) else {
        return Ok(&[]);
    };
    let state = repo.state();
    if amend {
        let op = match state {
            S::Merge => Some("merge"),
            S::CherryPick | S::CherryPickSequence => Some("cherry-pick"),
            S::Revert | S::RevertSequence => Some("revert"),
            _ => None,
        };
        if let Some(op) = op {
            return Err(GitError::new(
                "commit_amend_in_progress",
                format!("{op} 进行中不能 Amend，取消勾选后再提交"),
            ));
        }
    }
    Ok(match state {
        S::CherryPick | S::Revert => &["--allow-empty"],
        _ => &[],
    })
}

/// 停在合并、rebase 等中间时，不让切到别处。
///
/// `git checkout` 在冲突都解决之后会成功，同时悄悄删掉 `MERGE_HEAD`：之后的提交只有一个父提交，
/// git 从此以为没合并过（2026-12-27 实测 git 2.51.2）。rebase 停着时切走，`--continue` 会把剩下的提交
/// 接到别的分支上。`git switch` 本来就拒绝这些情况，这里与它一致。
///
/// 一次挑多个提交时，解决冲突后直接提交，`CHERRY_PICK_HEAD` 就没了，`state` 报 normal，
/// 剩下的还记在 `sequencer/todo` 里，切走同样会接错分支。
pub fn refuse_leaving_operation(path: &str) -> Result<()> {
    match state(path)? {
        "normal" => {
            if Repository::open(path)?
                .path()
                .join("sequencer/todo")
                .is_file()
            {
                return Err(GitError::new(
                    "operation_in_progress",
                    "上次一次处理多个提交（cherry-pick 或 revert）还没做完，现在切走，剩下的会接到别的分支上。\
                     请在命令行里运行 git status，按它的提示用 --continue 做完，或用 --abort 放弃",
                ));
            }
            Ok(())
        }
        now @ ("rebase" | "am") => Err(in_progress(now, "现在切走，剩下的提交会接到别的分支上")),
        now => Err(in_progress(now, "现在切走，进行到一半的状态会丢")),
    }
}

/// `git stash` 内部是 `reset --hard`，会删掉 `MERGE_HEAD` 等，见 [`refuse_leaving_operation`]。
/// rebase 与 `git am` 的状态在单独的目录里，不受影响；但暂存着的是当前这个提交的内容，
/// 收走之后 rebase 的 `--continue` 会当它是空的，跳过这个提交；am 会报没有改动（实测 git 2.51.2）。
/// 停在 `edit` 上的不拦：提交已经在分支上，暂存着的只是要追加的改动。
pub fn refuse_stash_during_operation(path: &str) -> Result<()> {
    match state(path)? {
        "normal" => Ok(()),
        now @ ("rebase" | "am") => {
            let repo = Repository::open(path)?;
            if repo.index()?.has_conflicts() {
                return Err(in_progress(now, "还有没解决的冲突，不能 stash"));
            }
            if repo.path().join("rebase-merge/amend").is_file() {
                return Ok(());
            }
            let head = repo.head()?.peel_to_tree()?;
            let staged = repo.diff_tree_to_index(Some(&head), None, None)?;
            if staged.deltas().len() == 0 {
                return Ok(());
            }
            let why = if now == "am" {
                "暂存着的是当前这个补丁的内容，收进 stash 之后就没法继续了"
            } else {
                "暂存着的是当前这个提交的内容，收进 stash 之后这个提交会从分支上消失"
            };
            Err(in_progress(now, why))
        }
        now => Err(in_progress(now, "现在 stash，进行到一半的状态会丢")),
    }
}

fn in_progress(state: &str, why: &str) -> GitError {
    let op = state.trim_end_matches("-sequence");
    GitError::new(
        "operation_in_progress",
        format!("仓库正停在 {op} 中间。{why}。先把它做完，或者放弃它"),
    )
}

/// 仓库是否停在某个需要用户收尾的操作中间（前端据此显示顶部横幅）。
///
/// 交给 libgit2 判断而不是自己拼 `<path>/.git/MERGE_HEAD`：linked worktree 里
/// `.git` 是个文件，状态文件在 `<主仓库>/.git/worktrees/<name>/` 下，
/// 手工拼路径在 worktree 里永远判成 normal。
pub fn state(path: &str) -> Result<&'static str> {
    use git2::RepositoryState as S;
    let repo = Repository::open(path)?;
    Ok(match repo.state() {
        S::Merge => "merge",
        S::Rebase | S::RebaseInteractive | S::RebaseMerge | S::ApplyMailboxOrRebase => "rebase",
        // `git am` 停下：收尾是 `am --continue / --abort`，横幅上的按钮与确认框要说对命令（第 51 条）
        S::ApplyMailbox => "am",
        S::CherryPick => "cherry-pick",
        S::Revert => "revert",
        // 一次挑 / 撤多个提交：提交一下只了结当前这一个，收尾是 `--continue`（第 51 条）。
        // 和单个分开，前端才不会说「提交以完成」（第 74 条）
        S::CherryPickSequence => "cherry-pick-sequence",
        S::RevertSequence => "revert-sequence",
        // bisect 不会留下冲突文件，也不挡提交，不值得占一条横幅
        S::Clean | S::Bisect => "normal",
    })
}
