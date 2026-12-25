//! 检出接到真 git 上。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

// 不用 `super::*`：它带进来的 gpui `test` 宏会让 `#[test]` 展开失败
use super::{run, Target};
use crate::test_repo::Repo;

fn branch(name: &str) -> Target {
    Target::Branch(name.to_string())
}

fn head(repo: &Repo) -> String {
    repo.read_git(&["rev-parse", "--abbrev-ref", "HEAD"])
}

/// main 上 a.txt 是 1，side 上是 2，当前在 main。
fn two_branches(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.git(&["branch", "-M", "main"]);
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("a.txt", b"2\n");
    repo.commit();
    repo.git(&["checkout", "-q", "main"]);
    repo
}

#[test]
fn switches_and_reports_the_new_head() {
    let repo = two_branches("co-plain");
    let now = run(repo.path(), &branch("side")).unwrap();
    assert_eq!(head(&repo), "side");
    assert_eq!(now, repo.read_git(&["rev-parse", "side"]));
}

#[test]
fn unsaved_work_survives_whether_or_not_the_switch_goes_through() {
    let repo = two_branches("co-dirty");
    // 不相干的改动跟着走
    repo.write("new.txt", b"n\n");
    run(repo.path(), &branch("side")).unwrap();
    assert_eq!(std::fs::read(repo.0.join("new.txt")).unwrap(), b"n\n");
    // 会被覆盖的改动：git 拒绝，什么都不动，并说出是哪个文件
    repo.write("a.txt", b"mine\n");
    let e = run(repo.path(), &branch("main")).unwrap_err();
    assert!(e.message.contains("a.txt"), "{}", e.message);
    assert_eq!(head(&repo), "side");
    assert_eq!(std::fs::read(repo.0.join("a.txt")).unwrap(), b"mine\n");
}

#[test]
fn a_branch_held_by_another_worktree_is_refused() {
    let repo = two_branches("co-held");
    let other = repo.0.join("wt");
    repo.git(&["worktree", "add", "-q", other.to_str().unwrap(), "side"]);
    let e = run(repo.path(), &branch("side")).unwrap_err();
    assert!(e.message.contains("wt"), "{}", e.message);
    assert_eq!(head(&repo), "main");
}

#[test]
fn a_tag_detaches_even_when_a_branch_has_the_same_name() {
    let repo = two_branches("co-tag");
    repo.git(&["tag", "-a", "-m", "t", "same", "side"]);
    repo.git(&["branch", "same", "main"]);
    let side = repo.read_git(&["rev-parse", "side"]);
    let now = run(repo.path(), &Target::Tag("same".into())).unwrap();
    assert_eq!((head(&repo).as_str(), &now), ("HEAD", &side));
    // 从游离 HEAD 回到分支；同名的 tag 不会抢走它
    let now = run(repo.path(), &branch("same")).unwrap();
    assert_eq!(head(&repo), "heads/same");
    assert_eq!(now, repo.read_git(&["rev-parse", "main"]));
}

#[test]
fn a_remote_branch_becomes_a_local_one_that_tracks_it() {
    let origin = two_branches("co-origin");
    let repo = Repo::new("co-clone");
    repo.git(&["remote", "add", "origin", origin.path()]);
    repo.git(&["fetch", "-q", "origin"]);
    run(repo.path(), &Target::Remote("origin/side".into())).unwrap();
    assert_eq!(head(&repo), "side");
    let up = repo.read_git(&["rev-parse", "--abbrev-ref", "side@{upstream}"]);
    assert_eq!(up, "origin/side");
}

#[test]
fn a_deleted_branch_is_not_rebuilt_from_the_remote() {
    let repo = two_branches("co-guess");
    repo.git(&["remote", "add", "origin", "."]);
    repo.git(&["update-ref", "refs/remotes/origin/lost", "side"]);
    assert!(run(repo.path(), &branch("lost")).is_err());
    assert_eq!(repo.read_git(&["branch", "--list", "lost"]), "");
    assert_eq!(head(&repo), "main");
}

#[test]
fn a_branch_that_is_gone_is_an_error() {
    let repo = two_branches("co-gone");
    // 名字和文件相同：不能当成「还原这个文件」
    repo.write("a.txt", b"mine\n");
    assert!(run(repo.path(), &branch("a.txt")).is_err());
    assert_eq!(std::fs::read(repo.0.join("a.txt")).unwrap(), b"mine\n");
}

/// 只有判定用得着的那几样：`.svn` 目录、配置文件、`svn/base` 分支。不需要真的 SVN。
#[test]
fn a_branch_behind_the_svn_baseline_is_left_to_the_released_app() {
    let repo = two_branches("co-svn");
    repo.git(&["branch", "svn/base", "main"]);
    repo.git(&["branch", "old", "main"]);
    // 基线往前走了一步，old 留在后面；side 从新基线上长出来
    repo.git(&["checkout", "-q", "svn/base"]);
    repo.write("b.txt", b"b\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-B", "side"]);
    std::fs::create_dir(repo.0.join(".svn")).unwrap();
    let config = r#"{"version":1,"mode":"svn-git","svnUrl":"file:///x","whitelist":["Code/"],"extensions":[".cs"]}"#;
    std::fs::create_dir(repo.0.join("Code")).unwrap();
    repo.write(".git/mygitclient.json", config.as_bytes());
    let tip = || repo.read_git(&["rev-parse", "HEAD"]);
    let before = tip();

    let e = run(repo.path(), &branch("old")).unwrap_err();
    assert_eq!(e.code, "gpui_branch_behind", "{}", e.message);
    assert_eq!((head(&repo).as_str(), tip()), ("side", before));
    // 没落后的照常切
    run(repo.path(), &branch("svn/base")).unwrap();
    assert_eq!(repo.read_git(&["branch", "--show-current"]), "svn/base");

    let info = crate::sidebar::read(repo.path()).unwrap();
    assert_eq!(info.capabilities.vcs, "svn");
    assert_eq!(info.behind_baseline, ["main", "old"]);
}
