#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 打开还没有提交的仓库（unborn HEAD），决策日志 `docs/superpowers/plans/2026-12-10-unborn-head-decisions.md`。
//!
//! 按前端 `openRepo` 的整条命令序列跑：只测 `engine::repo::open` 一个零件，
//! 漏掉后面哪一步报错，界面上照样是一条红条（AGENTS.md §6.2）。

use app_lib::commands::{diff, graph, repo, stash, worktree};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git not found");
    assert!(
        out.status.success(),
        "git {args:?} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn s(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

/// `git init` 之后什么都没提交。分支名显式给定，不受本机 `init.defaultBranch` 影响。
fn unborn_repo() -> TempDir {
    let d = TempDir::new().unwrap();
    let p = d.path();
    ok(p, &["init", "-q", "-b", "master"]);
    ok(p, &["config", "user.email", "t@t"]);
    ok(p, &["config", "user.name", "T"]);
    ok(p, &["config", "core.autocrlf", "false"]);
    d
}

fn commit_file(p: &Path, name: &str) {
    fs::write(p.join(name), name).unwrap();
    ok(p, &["add", "--", name]);
    ok(p, &["commit", "-q", "-m", name]);
}

#[test]
fn an_unborn_repo_with_staged_files_opens_through_the_whole_open_sequence() {
    let d = unborn_repo();
    let p = d.path();
    fs::write(p.join("a.txt"), "a").unwrap();
    ok(p, &["add", "a.txt"]);

    let info = repo::open_repo(s(p)).unwrap();
    assert_eq!(info.head, "master");
    assert_eq!(info.head_hash, "", "没有提交就没有 HEAD 的 oid");
    assert!(info.head_parents.is_empty());

    let g = graph::load_graph(s(p)).unwrap();
    assert!(g.commits.is_empty(), "实际：{:?}", g.commits.len());
    assert!(
        !g.refs.iter().any(|r| r.name == "HEAD"),
        "HEAD 没指向任何提交，不该有 HEAD 标签"
    );

    let st = diff::read_status(s(p)).unwrap();
    assert!(
        st.staged.iter().any(|f| f.path == "a.txt"),
        "暂存的文件要列在 Staged 里，实际：{:?}",
        st.staged
    );

    let wts = worktree::read_worktrees_cmd(s(p)).unwrap();
    assert_eq!(wts.len(), 1);
    // git worktree list 对没有提交的 HEAD 给 40 个 0。前端点侧边栏 worktree 时
    // 按这个形态认出「还没有提交」，不去图上找（`isUnbornHead`）
    assert_eq!(wts[0].head, "0".repeat(40));

    let up = repo::read_upstream(s(p)).unwrap();
    assert_eq!(up.branch, "master");
    assert_eq!(up.upstream, None);
    assert_eq!((up.ahead, up.behind), (0, 0));

    assert!(stash::read_stashes(s(p)).unwrap().is_empty());
}

#[test]
fn the_first_commit_makes_head_a_root_commit() {
    let d = unborn_repo();
    let p = d.path();
    commit_file(p, "a.txt");

    let info = repo::open_repo(s(p)).unwrap();
    assert_eq!(info.head, "master");
    assert_eq!(info.head_hash.len(), 40);
    assert!(info.head_parents.is_empty(), "根提交没有父提交");
    let g = graph::load_graph(s(p)).unwrap();
    assert_eq!(g.commits.len(), 1);
    assert_eq!(g.commits[0].id, info.head_hash);
}

#[test]
fn an_orphan_branch_opens_and_still_shows_the_other_branches() {
    let d = unborn_repo();
    let p = d.path();
    commit_file(p, "a.txt");
    let master = ok(p, &["rev-parse", "master"]);
    ok(p, &["switch", "-q", "--orphan", "side"]);

    let info = repo::open_repo(s(p)).unwrap();
    assert_eq!(info.head, "side");
    assert_eq!(info.head_hash, "");

    let g = graph::load_graph(s(p)).unwrap();
    assert_eq!(
        g.commits.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        vec![master.as_str()],
        "其他分支的提交照常显示"
    );

    let up = repo::read_upstream(s(p)).unwrap();
    assert_eq!(up.branch, "side");
    assert_eq!(up.upstream, None);
}

#[test]
fn head_pointing_at_a_name_that_is_a_directory_of_refs_is_still_unborn() {
    // 同 tests/discard.rs 的同名形态：HEAD → refs/heads/svn，但 svn/ 是个目录。
    // libgit2 读到目录返回 ENOTFOUND（futils.c），git_repository_head 改报 UnbornBranch。
    let d = unborn_repo();
    let p = d.path();
    commit_file(p, "a.txt");
    ok(p, &["branch", "svn/base"]);
    ok(p, &["symbolic-ref", "HEAD", "refs/heads/svn"]);

    let info = repo::open_repo(s(p)).unwrap();
    assert_eq!(info.head, "svn");
    assert_eq!(info.head_hash, "");
    let g = graph::load_graph(s(p)).unwrap();
    assert_eq!(
        g.commits.len(),
        1,
        "svn/base 和 master 指着的那个提交照常显示"
    );
}

/// 分支 ref 是 loose 文件时把它写成 `content`。`git commit` 刚写的 ref 一定是 loose 的，
/// 这里仍先确认没有 packed-refs，免得 libgit2 回落到 packed 那一份、测的不是损坏形态。
fn corrupt_branch_ref(p: &Path, content: &str) {
    assert!(!p.join(".git/packed-refs").exists());
    let r = p.join(".git/refs/heads/master");
    assert!(r.is_file());
    fs::write(r, content).unwrap();
}

#[test]
fn a_garbled_branch_ref_is_an_error_not_an_empty_repo() {
    // 计划第 4 节的教训：把「读不出 HEAD」当空仓库，ref 损坏时丢弃改动删过用户文件。
    let d = unborn_repo();
    let p = d.path();
    commit_file(p, "a.txt");
    corrupt_branch_ref(p, "this is not an oid\n");

    assert!(repo::open_repo(s(p)).is_err(), "乱码的 ref 不能当成空仓库");
    assert!(graph::load_graph(s(p)).is_err());
    assert!(repo::read_upstream(s(p)).is_err());
}

#[test]
fn a_branch_ref_to_a_missing_object_is_never_reported_as_unborn() {
    let d = unborn_repo();
    let p = d.path();
    commit_file(p, "a.txt");
    let missing = "1234567890123456789012345678901234567890";
    corrupt_branch_ref(p, &format!("{missing}\n"));

    // HEAD 本身解析得出 oid，只是对象不在：open 照实交出这个 oid（父提交读不出按空，
    // 见 repo.rs），绝不能给出空 head_hash —— 那正是前端认空仓库的形态。
    if let Ok(info) = repo::open_repo(s(p)) {
        assert_eq!(info.head_hash, missing);
    }
    assert!(
        graph::load_graph(s(p)).is_err(),
        "对象不在，提交图不能装作空图"
    );
}
