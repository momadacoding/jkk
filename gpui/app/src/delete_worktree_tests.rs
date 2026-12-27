//! 新建、删除 worktree 接到真 git 上。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

use super::{run, CHANGED};
use crate::ops::{run as run_op, Op};
use crate::test_repo::Repo;
use jkk_core::engine::worktree;
use jkk_core::engine::worktree_ops::worktree_delete_info;

fn repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.git(&["branch", "-M", "main"]);
    repo
}

/// 界面拿到的路径是 git 自己写的那一种。
fn path_of(repo: &Repo, name: &str) -> String {
    let trees = worktree::read_worktrees(repo.path()).unwrap();
    trees.into_iter().find(|w| w.name == name).unwrap().path
}

fn add(repo: &Repo, name: &str) -> Result<String, jkk_core::error::GitError> {
    run_op(repo.path(), &Op::NewWorktree(name.into())).map(|done| done.head)
}

#[test]
fn a_new_worktree_starts_a_branch_at_the_current_commit() {
    let repo = repo("wt-new");
    add(&repo, "wt-a").unwrap();
    let tree = path_of(&repo, "wt-a");
    assert_eq!(
        repo.read_git(&["-C", &tree, "branch", "--show-current"]),
        "wt-a"
    );
    assert_eq!(
        repo.read_git(&["rev-parse", "wt-a"]),
        repo.read_git(&["rev-parse", "main"])
    );
    assert_eq!(repo.read_git(&["status", "--porcelain"]), "");
}

/// 开着框时别处刚建了同名分支：不能悄悄检出那一条。
#[test]
fn a_branch_that_appeared_meanwhile_is_not_checked_out() {
    let repo = repo("wt-taken");
    repo.git(&["branch", "wt-a"]);
    assert!(add(&repo, "wt-a").is_err());
    assert_eq!(worktree::read_worktrees(repo.path()).unwrap().len(), 1);
}

/// 上次没删干净的目录还在：不覆盖里面的东西。
#[test]
fn a_leftover_folder_is_not_overwritten() {
    let repo = repo("wt-left");
    let left = repo.0.join(".worktrees").join("wt-a");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("mine.txt"), "x").unwrap();
    assert!(add(&repo, "wt-a").is_err());
    assert_eq!(std::fs::read_to_string(left.join("mine.txt")).unwrap(), "x");
}

#[test]
fn uncommitted_work_needs_a_second_yes_and_goes_to_the_trash() {
    let repo = repo("wt-dirty");
    add(&repo, "wt-a").unwrap();
    let tree = path_of(&repo, "wt-a");
    std::fs::write(format!("{tree}/new.txt"), "x").unwrap();
    let shown = worktree_delete_info(repo.path(), &tree).unwrap();
    let e = run(repo.path(), &tree, &shown, false).unwrap_err();
    assert_eq!(e.code, "worktree_dirty");
    assert!(std::path::Path::new(&tree).exists());

    let deleted = run(repo.path(), &tree, &shown, true).unwrap();
    let saved = std::path::Path::new(&deleted.trash_path).join("worktree/new.txt");
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "x");
    // 分支还在，主仓库里也没多出未跟踪文件
    assert_eq!(repo.read_git(&["branch", "--list", "wt-a"]).trim(), "wt-a");
    assert_eq!(repo.read_git(&["status", "--porcelain"]), "");
}

/// 框里没提会丢提交，点下之前才多出来：不能删。
#[test]
fn commits_that_would_be_lost_stop_the_delete_if_the_dialog_did_not_say() {
    let repo = repo("wt-lost");
    add(&repo, "wt-a").unwrap();
    let tree = path_of(&repo, "wt-a");
    repo.git(&["-C", &tree, "checkout", "-q", "--detach"]);
    let shown = worktree_delete_info(repo.path(), &tree).unwrap();
    repo.git(&["-C", &tree, "commit", "-q", "--allow-empty", "-m", "c"]);
    let e = run(repo.path(), &tree, &shown, true).unwrap_err();
    assert_eq!(e.code, CHANGED);
    assert!(std::path::Path::new(&tree).exists());

    let shown = worktree_delete_info(repo.path(), &tree).unwrap();
    assert_eq!(shown.only_here, Some(1));
    run(repo.path(), &tree, &shown, false).unwrap();
}

/// 还没有提交的仓库：git 会建一条空分支。
#[test]
fn a_repository_without_commits_can_still_get_and_lose_a_worktree() {
    let repo = Repo::new("wt-empty");
    add(&repo, "wt-a").unwrap();
    let tree = path_of(&repo, "wt-a");
    let shown = worktree_delete_info(repo.path(), &tree).unwrap();
    assert_eq!(shown.only_here, Some(0));
    run(repo.path(), &tree, &shown, false).unwrap();
    assert!(!std::path::Path::new(&tree).exists());
}
