//! merge / rebase / cherry-pick / revert 停下之后的整体收尾：Continue 与 Abort（第 51 条）。
//!
//! 走哪条子命令按 libgit2 读到的**原始**状态选，不按前端传来的字符串：`repo_state` 的 `rebase`
//! 也包括 libgit2 分不清的 `ApplyMailboxOrRebase`。前端传来的 `expected` 只用来核对「用户点按钮时
//! 看到的还是不是现在这个操作」。

use crate::engine::git_cli::{git_command, run_git, run_git_env};
use crate::engine::git_read::unmerged_paths;
use crate::engine::ignore::is_ignored;
use crate::engine::{proc, repo, svn_journal, svn_lock};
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
    if op == "rebase" {
        refuse_if_rebase_needs_editor(path)?;
    }
    match run_continue(path, op) {
        Ok(_) => Ok(ContinueOutcome::Done),
        Err(e) => {
            let still = repo::state(path).map(|s| s != "normal").unwrap_or(false);
            match conflict_count(path) {
                Ok(conflicts) if still && conflicts > 0 => {
                    Ok(ContinueOutcome::Stopped { conflicts })
                }
                _ => Err(explain_refusal(e)),
            }
        }
    }
}

/// `git <op> --continue`，失败时的说明 stderr 与 stdout 都收。
///
/// `run_git_env` 只收 stderr，而 rebase 的 `--continue` 有些拒绝写在 stdout 上（实测：工作区有没暂存的
/// 改动时 stderr 是空的），报到界面上就成了一条空白的错误。
fn run_continue(path: &str, op: &str) -> Result<()> {
    let mut cmd = git_command(path)?;
    cmd.args([op, "--continue"]).env("GIT_EDITOR", "true");
    let out = proc::output(&mut cmd)?;
    if out.status.success() {
        return Ok(());
    }
    let text = [&out.stderr, &out.stdout]
        .iter()
        .map(|b| String::from_utf8_lossy(b).trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Err(GitError::new("git_cli", text))
}

/// git 拒绝 `--continue` 的常见原因只给英文原文，前面补一句中文，原文保留在后面便于排查。
fn explain_refusal(e: GitError) -> GitError {
    // 实测（git 2.51，rebase 的 merge 后端）：冲突都暂存了、别的已跟踪文件有没暂存的改动时，
    // 报的是「You must edit all merge conflicts」，写在 stdout 上。走到这里之前已经确认 index 里
    // 没有冲突，所以它说的其实是没暂存的改动
    let hint = if e.message.contains("unstaged changes")
        || e.message.contains("You must edit all merge conflicts")
    {
        "工作区还有没暂存的改动。暂存或撤销之后再继续。"
    } else if e.message.contains("is now empty") {
        "冲突解成了与 HEAD 相同，git 不会自动提交一个空的提交。要记下这个空提交，用下方提交框提交；\
         不要它的话，在命令行里用 --skip 跳过。"
    } else {
        return e;
    };
    GitError::new(&e.code, format!("{hint}\n\n{}", e.message))
}

/// 交互式 rebase 接下来还有要编辑提交说明的步骤时拒绝（review 第 4 条）。
///
/// `GIT_EDITOR=true` 对整个 `rebase --continue` 生效，后面所有步骤都会照单全收：`reword` 的说明不改、
/// `squash` 的说明直接拼起来，用户计划好的编辑悄悄没了。当前这一步（`done` 的最后一行）是 squash
/// 时同理。这时只能交给命令行。
fn refuse_if_rebase_needs_editor(path: &str) -> Result<()> {
    let dir = Repository::open(path)?.path().join("rebase-merge");
    let current = std::fs::read_to_string(dir.join("done"))
        .ok()
        .and_then(|s| s.lines().rev().find(|l| is_step(l)).map(str::to_string));
    let todo = std::fs::read_to_string(dir.join("git-rebase-todo")).unwrap_or_default();
    let needs = current
        .iter()
        .map(String::as_str)
        .chain(todo.lines())
        .any(step_needs_editor);
    if needs {
        return Err(GitError::new(
            "rebase_needs_editor",
            "这次交互式 rebase 后面还有要编辑提交说明的步骤（reword / squash 等），\
             应用里没有编辑器。请在命令行里运行 git rebase --continue",
        ));
    }
    Ok(())
}

fn is_step(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && !t.starts_with('#')
}

/// todo 里这一步会不会起编辑器：`reword` / `squash`，带 `-c` 的 `fixup` 与 `merge`（git-rebase 文档）。
fn step_needs_editor(line: &str) -> bool {
    if !is_step(line) {
        return false;
    }
    let mut words = line.split_whitespace();
    let cmd = words.next().unwrap_or("");
    let flag = words.next().unwrap_or("");
    match cmd {
        "r" | "reword" | "s" | "squash" => true,
        "f" | "fixup" | "m" | "merge" => flag == "-c",
        _ => false,
    }
}

/// `git <op> --abort`：HEAD、index、工作区回到操作开始之前，已经解决的冲突一并丢掉。
/// 前端负责二次确认。有冲突也照样能放弃，不检查。
pub fn abort_operation(path: &str, expected: &str) -> Result<()> {
    let op = precheck(path, expected)?;
    run_git_env(path, &[op, "--abort"], &[("GIT_EDITOR", "true")]).map_err(explain_stuck_abort)?;
    Ok(())
}

/// 放弃会盖掉没提交的内容时，git 整个拒绝，什么都不动（实测 git 2.51.2）。
///
/// 不能建议「先暂存」：`--abort` 会丢掉已经暂存的，照做就等于丢弃。
fn explain_stuck_abort(e: GitError) -> GitError {
    let hint = if e.message.contains("not uptodate") {
        "放弃会覆盖下面这个文件里没提交的改动，git 没敢动，什么都没做。\
         要留就先把它复制到仓库外面；然后丢弃它的改动，再放弃。暂存它没有用，已暂存的也会丢。"
    } else if e
        .message
        .to_lowercase()
        // rebase 报复数、小写，merge 报单数、首字母大写
        .contains("untracked working tree file")
    {
        "放弃会覆盖下面这些未跟踪的文件，git 没敢动，什么都没做。先把它们挪到别处，再放弃。"
    } else {
        return e;
    };
    GitError::new(&e.code, format!("{hint}\n\n{}", e.message))
}

/// 分支原来的提交里有、现在的 index 里没有的路径，磁盘上却有一份被忽略的文件：
/// `rebase --abort` 会不声不响地盖掉它（实测 git 2.51.2；没被忽略的 git 会拒绝）。
fn ignored_overwritten(repo: &Repository) -> Result<Vec<String>> {
    let orig = ["rebase-merge", "rebase-apply"]
        .iter()
        .find_map(|d| std::fs::read_to_string(repo.path().join(d).join("orig-head")).ok());
    let (Some(orig), Some(root)) = (orig, repo.workdir()) else {
        return Ok(Vec::new());
    };
    let tree = repo
        .find_commit(git2::Oid::from_str(orig.trim())?)?
        .tree()?;
    let index = repo.index()?;
    let mut out = Vec::new();
    for delta in repo
        .diff_tree_to_index(Some(&tree), Some(&index), None)?
        .deltas()
    {
        if delta.status() != git2::Delta::Deleted {
            continue;
        }
        let Some(path) = delta.old_file().path() else {
            continue;
        };
        if std::fs::symlink_metadata(root.join(path)).is_ok() && is_ignored(repo, path)? {
            out.push(path.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(out)
}

/// 放弃会做什么，算给确认框看；真正动手前再算一遍，和框里写的不一样就不做。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AbortPlan {
    /// `repo::state` 的取值
    pub state: String,
    /// 除了冲突和已暂存的，还会丢掉改动的文件。
    ///
    /// 只有 rebase 会：它的 `--abort` 是 `reset --hard`，和冲突无关的文件也一起还原，
    /// 挡在路上的被忽略文件也会被盖掉。
    /// 其余几种留着没暂存的改动（实测 git 2.51.2，`git am` 同样）。
    pub lost: Vec<String>,
    /// 是哪一次操作：HEAD 与各个 `*_HEAD` 指着的提交。光看状态分不清「这次合并」和「下一次合并」
    mark: Vec<Option<git2::Oid>>,
}

pub fn abort_plan(path: &str, expected: &str) -> Result<AbortPlan> {
    let op = precheck(path, expected)?;
    let repo = Repository::open(path)?;
    let mut lost = Vec::new();
    if op == "rebase" {
        let conflicted = unmerged_paths(path)?;
        lost.extend(
            run_git(path, &["diff", "--name-only", "-z"])?
                .split('\0')
                .filter(|p| !p.is_empty() && !conflicted.iter().any(|c| c == p))
                .map(str::to_string),
        );
        lost.extend(ignored_overwritten(&repo)?);
    }
    let heads = [
        "HEAD",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
    ];
    Ok(AbortPlan {
        state: expected.to_string(),
        lost,
        mark: heads.map(|h| repo.refname_to_id(h).ok()).to_vec(),
    })
}

/// 按确认过的计划放弃。
pub fn abort_planned(path: &str, plan: &AbortPlan) -> Result<()> {
    if abort_plan(path, &plan.state)? != *plan {
        return Err(GitError::new(
            "operation_changed",
            "仓库刚刚又变了，什么都没做。请重新点一次",
        ));
    }
    abort_operation(path, &plan.state)
}

#[cfg(test)]
mod tests {
    use super::step_needs_editor;

    #[test]
    fn todo_steps_that_open_the_editor() {
        for l in [
            "reword abc msg",
            "r abc msg",
            "squash abc",
            "s abc",
            "fixup -c abc",
            "merge -c abc topic",
        ] {
            assert!(step_needs_editor(l), "{l}");
        }
        for l in [
            "pick abc msg",
            "fixup abc",
            "fixup -C abc",
            "merge -C abc topic",
            "edit abc",
            "exec make",
            "# reword abc",
            "",
            "break",
        ] {
            assert!(!step_needs_editor(l), "{l}");
        }
    }
}
