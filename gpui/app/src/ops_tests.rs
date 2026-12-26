//! 对分支、tag、提交动手，接到真 git 上。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

// 不用 `super::*`：它带进来的 gpui `test` 宏会让 `#[test]` 展开失败
use super::{run, Op};
use crate::checkout::Target;
use crate::test_repo::Repo;

/// main 上 a.txt 是 1，side 从它长出一步改成 2，当前在 main。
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

fn at(repo: &Repo, rev: &str) -> String {
    repo.read_git(&["rev-parse", rev])
}

fn new_branch(name: &str, start: Option<&str>) -> Op {
    Op::NewBranch {
        name: name.into(),
        start: start.map(str::to_string),
    }
}

fn new_tag(name: &str, hash: &str) -> Op {
    Op::NewTag {
        name: name.into(),
        hash: hash.into(),
    }
}

#[test]
fn a_new_branch_starts_where_asked_and_does_not_switch() {
    let repo = two_branches("op-new");
    // 同名 tag 指着 main：从分支 side 开，就得是分支的位置
    repo.git(&["tag", "side", "main"]);
    let side = at(&repo, "refs/heads/side");
    run(repo.path(), &new_branch("功能/新", Some("refs/heads/side"))).unwrap();
    assert_eq!(at(&repo, "refs/heads/功能/新"), side);
    run(repo.path(), &new_branch("here", None)).unwrap();
    assert_eq!(at(&repo, "refs/heads/here"), at(&repo, "refs/heads/main"));
    assert_eq!(repo.read_git(&["branch", "--show-current"]), "main");
}

#[test]
fn names_git_would_take_as_options_are_refused_and_nothing_is_lost() {
    let repo = two_branches("op-dash");
    repo.git(&["tag", "v1", "side"]);
    let refs = || repo.read_git(&["for-each-ref"]);
    let before = refs();
    for op in [
        new_branch("-D", Some("side")),
        new_branch("-f", Some("side")),
        new_tag("-d", "v1"),
        new_branch("main", Some("side")),
        new_branch("a b", None),
        Op::RenameBranch {
            old: "side".into(),
            new: "-D".into(),
        },
        Op::RenameBranch {
            old: "side".into(),
            new: "main".into(),
        },
    ] {
        assert!(run(repo.path(), &op).is_err(), "{op:?}");
        assert_eq!(refs(), before, "{op:?}");
    }
}

#[test]
fn renaming_the_current_branch_keeps_it_checked_out() {
    let repo = two_branches("op-rename");
    let tip = at(&repo, "main");
    let op = Op::RenameBranch {
        old: "main".into(),
        new: "trunk/x".into(),
    };
    assert_eq!(run(repo.path(), &op).unwrap(), tip);
    assert_eq!(repo.read_git(&["branch", "--show-current"]), "trunk/x");
}

#[test]
fn a_tag_is_pushed_and_an_existing_one_is_never_moved() {
    let origin = Repo::new("op-tag-origin");
    let repo = two_branches("op-tag");
    repo.git(&["remote", "add", "origin", origin.path()]);
    let (main, side) = (at(&repo, "main"), at(&repo, "side"));
    run(repo.path(), &new_tag("v1", &main)).unwrap();
    assert!(run(repo.path(), &new_tag("v1", &side)).is_err());
    assert_eq!(at(&repo, "refs/tags/v1"), main);
    run(repo.path(), &Op::PushTag("v1".into())).unwrap();
    assert_eq!(at(&origin, "refs/tags/v1"), main);
}

#[test]
fn a_remote_branch_is_deleted_there_and_the_local_one_stays() {
    let origin = Repo::new("op-del-origin");
    let repo = two_branches("op-del");
    repo.git(&["remote", "add", "origin", origin.path()]);
    repo.git(&["push", "-q", "origin", "main", "side"]);
    origin.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    run(repo.path(), &Op::DeleteRemote("origin/side".into())).unwrap();
    assert_eq!(origin.read_git(&["branch", "--list", "side"]), "");
    assert!(!at(&repo, "refs/heads/side").is_empty());
    // 远程的默认分支不给删
    assert!(run(repo.path(), &Op::DeleteRemote("origin/main".into())).is_err());
    assert!(!at(&origin, "refs/heads/main").is_empty());
}

#[test]
fn cherry_pick_and_revert_move_head() {
    let repo = two_branches("op-pick");
    let side = at(&repo, "side");
    // 岔开一步，不然挑过来的提交和原来的是同一个
    repo.write("b.txt", b"b\n");
    repo.commit();
    let picked = run(repo.path(), &Op::CherryPick(side.clone())).unwrap();
    assert_eq!(picked, at(&repo, "main"));
    assert_eq!(std::fs::read(repo.0.join("a.txt")).unwrap(), b"2\n");
    let undone = run(repo.path(), &Op::Revert(picked.clone())).unwrap();
    assert_ne!(undone, picked);
    assert_eq!(std::fs::read(repo.0.join("a.txt")).unwrap(), b"1\n");
}

#[test]
fn a_conflict_says_the_repository_is_halfway_and_other_failures_do_not() {
    let repo = two_branches("op-conflict");
    let side = at(&repo, "side");
    // 有没提交的改动：git 直接拒绝，什么都没开始
    repo.write("a.txt", b"mine\n");
    let e = run(repo.path(), &Op::CherryPick(side.clone())).unwrap_err();
    assert!(!e.message.contains("停在半路"), "{}", e.message);
    assert_eq!(std::fs::read(repo.0.join("a.txt")).unwrap(), b"mine\n");

    repo.commit();
    let e = run(repo.path(), &Op::CherryPick(side)).unwrap_err();
    assert!(e.message.contains("停在半路"), "{}", e.message);
}

#[test]
fn being_halfway_from_before_is_not_blamed_on_this_operation() {
    let repo = two_branches("op-midmerge");
    let side = at(&repo, "side");
    repo.git(&["checkout", "-q", "-b", "third"]);
    repo.write("c.txt", b"c\n");
    repo.commit();
    repo.git(&["checkout", "-q", "main"]);
    // 合并已经解好、暂存好，只差提交：去 Abort 会把它丢掉
    repo.git(&["merge", "-q", "--no-ff", "--no-commit", "third"]);
    let e = run(repo.path(), &Op::CherryPick(side)).unwrap_err();
    assert!(!e.message.contains("停在半路"), "{}", e.message);
    assert!(!at(&repo, "MERGE_HEAD").is_empty());
}

#[test]
fn picking_what_is_already_here_is_not_called_a_conflict() {
    let repo = two_branches("op-empty");
    let main = at(&repo, "main");
    let e = run(repo.path(), &Op::CherryPick(main)).unwrap_err();
    assert!(e.message.contains("停在半路"), "{}", e.message);
    assert!(e.message.contains("没有冲突"), "{}", e.message);
}

#[test]
fn a_patch_holds_that_one_commit() {
    let repo = two_branches("op-patch");
    let out = repo.0.join("改动 1.patch");
    let op = Op::SavePatch {
        hash: at(&repo, "side"),
        out: out.to_str().unwrap().into(),
    };
    run(repo.path(), &op).unwrap();
    let patch = std::fs::read_to_string(out).unwrap();
    assert!(patch.contains("-1\n+2\n"), "{patch}");
}

#[test]
fn checking_out_a_commit_detaches() {
    let repo = two_branches("op-commit");
    let side = at(&repo, "side");
    let op = Op::Checkout(Target::Commit(side.clone()));
    assert_eq!(run(repo.path(), &op).unwrap(), side);
    assert_eq!(repo.read_git(&["branch", "--show-current"]), "");
}
