//! 删除分支接到真 git 上。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

// 不用 `super::*`：它带进来的 gpui `test` 宏会让 `#[test]` 展开失败
use super::{read, run, CHANGED};
use crate::test_repo::Repo;
use jkk_view::refs::delete::{RemoteBranch, Step, Targets};

/// main 与多一个提交的 `feat/x`，都推到了 origin；当前在 main。
fn pushed(name: &str) -> (Repo, Repo) {
    let origin = Repo::new(&format!("{name}-origin"));
    let repo = Repo::new(name);
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.git(&["branch", "-M", "main"]);
    repo.git(&["checkout", "-q", "-b", "feat/x"]);
    repo.write("a.txt", b"2\n");
    repo.commit();
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["remote", "add", "origin", origin.path()]);
    repo.git(&["push", "-q", "-u", "origin", "main", "feat/x"]);
    origin.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    (repo, origin)
}

fn remote(branch: &str) -> Option<RemoteBranch> {
    Some(RemoteBranch {
        remote: "origin".into(),
        branch: branch.into(),
    })
}

fn has(repo: &Repo, branch: &str) -> bool {
    !repo.read_git(&["branch", "--list", branch]).is_empty()
}

#[test]
fn an_unmerged_branch_goes_and_the_remote_one_only_when_asked() {
    let (repo, origin) = pushed("del-local");
    let shown = read(repo.path(), "feat/x", &[]).unwrap();
    assert_eq!(shown.info.upstream.as_deref(), Some("origin/feat/x"));
    let (done, result) = run(repo.path(), "feat/x", &[], &shown, &[], &Targets::default());
    result.unwrap();
    assert!(done.is_empty());
    assert!(!has(&repo, "feat/x"));
    assert!(has(&origin, "feat/x"));
}

#[test]
fn a_commit_made_after_the_dialog_was_read_stops_the_delete() {
    let (repo, origin) = pushed("del-moved");
    let shown = read(repo.path(), "feat/x", &[]).unwrap();
    repo.git(&["checkout", "-q", "feat/x"]);
    repo.write("a.txt", b"3\n");
    repo.commit();
    repo.git(&["checkout", "-q", "main"]);
    let targets = Targets {
        remote: remote("feat/x"),
        ..Targets::default()
    };
    let (done, result) = run(repo.path(), "feat/x", &[], &shown, &[], &targets);
    assert_eq!(result.unwrap_err().code, CHANGED);
    assert!(done.is_empty());
    assert!(has(&repo, "feat/x") && has(&origin, "feat/x"));
}

#[test]
fn a_failed_last_step_reports_what_went_and_the_retry_finishes() {
    let (repo, origin) = pushed("del-half");
    let shown = read(repo.path(), "feat/x", &[]).unwrap();
    let targets = Targets {
        remote: remote("feat/x"),
        ..Targets::default()
    };
    // 别的 git 正占着这条分支的锁：远程删得掉，本地删不掉
    let lock = repo.0.join(".git/refs/heads/feat/x.lock");
    std::fs::write(&lock, b"").unwrap();
    let (done, result) = run(repo.path(), "feat/x", &[], &shown, &[], &targets);
    assert!(result.is_err());
    assert_eq!(done, [Step::Remote]);
    assert!(has(&repo, "feat/x") && !has(&origin, "feat/x"));

    std::fs::remove_file(&lock).unwrap();
    let (_, result) = run(
        repo.path(),
        "feat/x",
        &[],
        &shown,
        &done,
        &Targets::default(),
    );
    result.unwrap();
    assert!(!has(&repo, "feat/x"));
}

#[test]
fn the_remote_default_branch_is_refused_before_anything_goes() {
    let (repo, origin) = pushed("del-default");
    repo.git(&["checkout", "-q", "feat/x"]);
    let shown = read(repo.path(), "main", &[]).unwrap();
    let targets = Targets {
        remote: remote("main"),
        ..Targets::default()
    };
    let (done, result) = run(repo.path(), "main", &[], &shown, &[], &targets);
    assert!(result.is_err());
    assert!(done.is_empty());
    assert!(has(&repo, "main") && has(&origin, "main"));
}

#[test]
fn a_worktree_with_changes_is_not_deleted_until_forced() {
    let (repo, _origin) = pushed("del-dirty");
    let tree = repo.0.join("wt");
    repo.git(&["worktree", "add", "-q", tree.to_str().unwrap(), "feat/x"]);
    std::fs::write(tree.join("a.txt"), b"mine\n").unwrap();
    let shown = read(repo.path(), "feat/x", &[]).unwrap();
    let worktree = shown.info.worktree.as_ref().map(|w| w.path.clone());
    assert!(worktree.is_some());
    let mut targets = Targets {
        worktree,
        ..Targets::default()
    };
    let (done, result) = run(repo.path(), "feat/x", &[], &shown, &[], &targets);
    assert_eq!(result.unwrap_err().code, "worktree_dirty");
    assert!(done.is_empty());
    assert_eq!(std::fs::read(tree.join("a.txt")).unwrap(), b"mine\n");
    assert!(has(&repo, "feat/x"));

    targets.force_worktree = true;
    let (done, result) = run(repo.path(), "feat/x", &[], &shown, &[], &targets);
    result.unwrap();
    assert_eq!(done, [Step::Worktree]);
    assert!(!tree.exists() && !has(&repo, "feat/x"));
}

#[test]
fn a_branch_that_is_already_gone_is_an_error() {
    let (repo, _origin) = pushed("del-gone");
    let e = read(repo.path(), "lost", &[]).map(|_| ()).unwrap_err();
    assert_eq!(e.code, "branch_gone");
}
