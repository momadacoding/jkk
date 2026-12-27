//! 对分支、tag、提交动手，接到真 git 上。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

// 不用 `super::*`：它带进来的 gpui `test` 宏会让 `#[test]` 展开失败
use super::{add_offer, run, Offer, Op, StashRef, MAX_UNDO};
use crate::checkout::Target;
use crate::test_repo::Repo;
use jkk_core::engine::{operation, repo};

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
    assert_eq!(run(repo.path(), &op).unwrap().head, tip);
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
    let picked = run(repo.path(), &Op::CherryPick(side.clone()))
        .unwrap()
        .head;
    assert_eq!(picked, at(&repo, "main"));
    assert_eq!(std::fs::read(repo.0.join("a.txt")).unwrap(), b"2\n");
    let undone = run(repo.path(), &Op::Revert(picked.clone())).unwrap().head;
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
    assert_eq!(run(repo.path(), &op).unwrap().head, side);
    assert_eq!(repo.read_git(&["branch", "--show-current"]), "");
}

/// 本地 main 跟踪 origin/main，另有一个克隆 `other` 代表同事。
fn with_origin(name: &str) -> (Repo, Repo, Repo) {
    let origin = Repo::new(&format!("{name}-origin"));
    origin.git(&["config", "core.bare", "true"]);
    let repo = two_branches(name);
    repo.git(&["remote", "add", "origin", origin.path()]);
    repo.git(&["push", "-q", "-u", "origin", "main"]);
    let other = Repo::new(&format!("{name}-other"));
    other.git(&["remote", "add", "origin", origin.path()]);
    other.git(&["fetch", "-q"]);
    other.git(&["checkout", "-q", "-b", "main", "origin/main"]);
    (origin, repo, other)
}

fn push(branch: &str, force: bool) -> Op {
    Op::Push {
        branch: branch.into(),
        force,
    }
}

const PULL: Op = Op::Pull { rebase: false };

#[test]
fn fetch_brings_news_without_moving_the_branch_and_pull_moves_it() {
    let (_origin, repo, other) = with_origin("op-pull");
    other.write("b.txt", b"b\n");
    other.commit();
    other.git(&["push", "-q"]);
    let (old, new) = (at(&repo, "main"), at(&other, "main"));
    run(repo.path(), &Op::Fetch { all: false }).unwrap();
    assert_eq!(at(&repo, "origin/main"), new);
    assert_eq!(at(&repo, "main"), old);
    assert_eq!(run(repo.path(), &PULL).unwrap().head, new);
    assert!(repo.0.join("b.txt").exists());
    // 没有新东西也算成功，HEAD 不动
    assert_eq!(run(repo.path(), &PULL).unwrap().head, new);
}

#[test]
fn a_pull_that_conflicts_says_how_to_get_out() {
    let (_origin, repo, other) = with_origin("op-pull-conflict");
    other.write("a.txt", b"theirs\n");
    other.commit();
    other.git(&["push", "-q"]);
    repo.write("a.txt", b"mine\n");
    repo.commit();
    repo.git(&["config", "pull.rebase", "false"]);
    repo.git(&["config", "pull.ff", "only"]);
    let mine = at(&repo, "main");
    let e = run(repo.path(), &PULL).unwrap_err();
    assert!(e.message.contains("Ctrl+点击 Pull"), "{}", e.message);
    assert_eq!(at(&repo, "main"), mine);
    // 别的原因失败时不提 rebase：工作区有改动，rebase 一样过不去
    repo.git(&["config", "pull.ff", "false"]);
    repo.write("a.txt", b"dirty\n");
    let e = run(repo.path(), &PULL).unwrap_err();
    assert!(!e.message.contains("Ctrl+点击 Pull"), "{}", e.message);
    repo.write("a.txt", b"mine\n");
    repo.git(&["config", "pull.ff", "true"]);
    let e = run(repo.path(), &PULL).unwrap_err();
    assert!(e.message.contains("提交就算完成"), "{}", e.message);
    assert!(!e.message.contains("Ctrl+点击 Pull"), "{}", e.message);
    repo.git(&["merge", "--abort"]);
    // rebase 停住时，提交一下并不能收尾
    let e = run(repo.path(), &Op::Pull { rebase: true }).unwrap_err();
    assert!(e.message.contains("停在半路"), "{}", e.message);
    assert!(!e.message.contains("提交就算完成"), "{}", e.message);
}

#[test]
fn push_goes_only_from_the_branch_that_was_asked_for() {
    let (origin, repo, _other) = with_origin("op-push");
    repo.git(&["checkout", "-q", "side"]);
    let before = at(&origin, "refs/heads/main");
    for force in [false, true] {
        let e = run(repo.path(), &push("main", force)).unwrap_err();
        assert!(e.message.contains("side"), "{}", e.message);
    }
    assert_eq!(at(&origin, "refs/heads/main"), before);
    assert_eq!(origin.read_git(&["branch", "--list", "side"]), "");
    // 没有上游的分支，第一次推就设好
    run(repo.path(), &push("side", false)).unwrap();
    assert_eq!(at(&origin, "refs/heads/side"), at(&repo, "side"));
    assert_eq!(at(&repo, "side@{upstream}"), at(&repo, "side"));
}

#[test]
fn force_push_replaces_my_own_history_but_never_unseen_work() {
    let (origin, repo, other) = with_origin("op-force");
    repo.git(&["commit", "-q", "--amend", "-m", "改过"]);
    assert!(run(repo.path(), &push("main", false)).is_err());
    run(repo.path(), &push("main", true)).unwrap();
    assert_eq!(at(&origin, "refs/heads/main"), at(&repo, "main"));

    other.git(&["fetch", "-q"]);
    other.git(&["reset", "-q", "--hard", "origin/main"]);
    other.write("b.txt", b"b\n");
    other.commit();
    other.git(&["push", "-q"]);
    let theirs = at(&origin, "refs/heads/main");
    repo.git(&["commit", "-q", "--amend", "-m", "又改"]);
    // 后台 Fetch 已经看见了它，但没合进来过
    run(repo.path(), &Op::Fetch { all: false }).unwrap();
    assert!(run(repo.path(), &push("main", true)).is_err());
    assert_eq!(at(&origin, "refs/heads/main"), theirs);
}

/// 从新到旧。
fn stashes(repo: &Repo) -> Vec<StashRef> {
    let list = jkk_core::engine::stash::list(repo.path()).unwrap();
    list.into_iter()
        .map(|s| StashRef {
            hash: s.hash,
            label: s.message.clone(),
            message: s.message,
        })
        .collect()
}

fn read(repo: &Repo, file: &str) -> String {
    std::fs::read_to_string(repo.0.join(file)).unwrap()
}

#[test]
fn stash_takes_new_files_too_unless_asked_not_to() {
    let repo = two_branches("op-stash");
    let all = Op::StashPush { untracked: true };
    let tracked = Op::StashPush { untracked: false };
    let e = run(repo.path(), &all).unwrap_err();
    assert!(e.message.contains("没有可以收起的改动"), "{}", e.message);
    repo.write("new.txt", b"n\n");
    let e = run(repo.path(), &tracked).unwrap_err();
    assert!(e.message.contains("新增文件"), "{}", e.message);
    assert!(repo.0.join("new.txt").exists());
    repo.write("a.txt", b"mine\n");
    run(repo.path(), &tracked).unwrap();
    assert_eq!(read(&repo, "a.txt"), "1\n");
    assert!(repo.0.join("new.txt").exists());
    run(repo.path(), &all).unwrap();
    assert!(!repo.0.join("new.txt").exists());
    assert_eq!(stashes(&repo).len(), 2);
}

#[test]
fn a_stash_is_found_by_what_it_is_not_by_where_it_was() {
    let repo = two_branches("op-stash-moved");
    repo.write("a.txt", b"first\n");
    repo.git(&["stash", "push", "-q", "-m", "first"]);
    let first = stashes(&repo).remove(0);
    // 界面上它还是 {0}，别处又压了一条，它成了 {1}
    repo.write("a.txt", b"second\n");
    repo.git(&["stash", "push", "-q", "-m", "second"]);
    run(repo.path(), &Op::StashApply(first.clone())).unwrap();
    assert_eq!(read(&repo, "a.txt"), "first\n");
    assert_eq!(stashes(&repo).len(), 2);
    repo.git(&["checkout", "-q", "--", "a.txt"]);
    run(repo.path(), &Op::StashPop(first.clone())).unwrap();
    assert_eq!(read(&repo, "a.txt"), "first\n");
    assert_eq!(stashes(&repo)[0].message, "On main: second");
    // 已经没有了：剩下那条谁也不能动
    repo.git(&["checkout", "-q", "--", "a.txt"]);
    for op in [
        Op::StashApply(first.clone()),
        Op::StashPop(first.clone()),
        Op::StashDrop(first.clone()),
    ] {
        assert!(run(repo.path(), &op).is_err(), "{op:?}");
        assert_eq!(read(&repo, "a.txt"), "1\n");
        assert_eq!(stashes(&repo).len(), 1);
    }
}

#[test]
fn a_dropped_stash_can_be_put_back_with_its_untracked_files() {
    let repo = two_branches("op-stash-drop");
    repo.write("new.txt", b"n\n");
    run(repo.path(), &Op::StashPush { untracked: true }).unwrap();
    let it = stashes(&repo).remove(0);
    run(repo.path(), &Op::StashDrop(it.clone())).unwrap();
    assert!(stashes(&repo).is_empty());
    run(repo.path(), &Op::StashRestore(it.clone())).unwrap();
    assert_eq!(stashes(&repo), std::slice::from_ref(&it));
    run(repo.path(), &Op::StashPop(it)).unwrap();
    assert_eq!(read(&repo, "new.txt"), "n\n");
}

#[test]
fn a_stash_that_conflicts_is_explained_and_kept() {
    let repo = two_branches("op-stash-conflict");
    repo.write("a.txt", b"stashed\n");
    run(repo.path(), &Op::StashPush { untracked: true }).unwrap();
    repo.write("a.txt", b"moved on\n");
    repo.commit();
    let it = stashes(&repo).remove(0);
    let e = run(repo.path(), &Op::StashPop(it.clone())).unwrap_err();
    assert!(e.message.contains("有冲突"), "{}", e.message);
    assert_eq!(stashes(&repo), [it]);
}

#[test]
fn a_force_push_that_config_sends_elsewhere_is_refused() {
    let (_origin, repo, _other) = with_origin("op-force-away");
    let fork = Repo::new("op-force-away-fork");
    fork.git(&["config", "core.bare", "true"]);
    repo.git(&["remote", "add", "fork", fork.path()]);
    repo.git(&["push", "-q", "fork", "main"]);
    let theirs = at(&fork, "refs/heads/main");
    repo.git(&["config", "remote.pushDefault", "fork"]);
    repo.git(&["commit", "-q", "--amend", "-m", "改过"]);
    let e = run(repo.path(), &push("main", true)).unwrap_err();
    assert!(e.message.contains("fork"), "{}", e.message);
    assert_eq!(at(&fork, "refs/heads/main"), theirs);
}

fn stash_ref(n: usize) -> StashRef {
    StashRef {
        hash: n.to_string(),
        label: n.to_string(),
        message: n.to_string(),
    }
}

fn undo(n: usize) -> Offer {
    Offer {
        op: Op::StashRestore(stash_ref(n)),
        failed: false,
    }
}

fn retry(op: Op) -> Offer {
    Offer { op, failed: true }
}

#[test]
fn undo_and_retry_do_not_push_each_other_out() {
    let mut offers = Vec::new();
    add_offer(&mut offers, undo(0));
    add_offer(&mut offers, retry(new_branch("a", None)));
    add_offer(&mut offers, retry(new_branch("b", None)));
    assert_eq!(offers, [undo(0), retry(new_branch("b", None))]);
    for n in 1..=MAX_UNDO {
        add_offer(&mut offers, undo(n));
    }
    // 最早删的那条让位，没做成的还在
    assert!(!offers.contains(&undo(0)));
    assert!(offers.contains(&undo(1)) && offers.contains(&undo(MAX_UNDO)));
    assert!(offers.contains(&retry(new_branch("b", None))));
    // 恢复没成功：同一条换个说法，不变成两条
    let count = offers.len();
    add_offer(&mut offers, retry(Op::StashRestore(stash_ref(1))));
    assert_eq!(offers.len(), count);
}

#[test]
fn a_retry_that_follows_head_says_where_it_will_land() {
    let here = retry(new_branch("a", None)).text(Some("topic"));
    assert!(here.contains("topic"), "{here}");
    let fixed = retry(new_branch("a", Some("refs/heads/main"))).text(Some("topic"));
    assert!(!fixed.contains("topic"), "{fixed}");
}

#[test]
fn a_new_worktree_waits_until_head_stops_moving() {
    let tree = Op::NewWorktree("wt-a".into());
    let fetch = Op::Fetch { all: false };
    assert!(tree.waits_for(&PULL));
    assert!(!tree.waits_for(&fetch));
    // 反过来不用等：开始建的时候起点就定了
    assert!(!fetch.waits_for(&tree));
    assert!(fetch.waits_for(&PULL));
}

fn stopped_plan(repo: &Repo, state: &str) -> Op {
    Op::Abort(operation::abort_plan(repo.path(), state).unwrap())
}

#[test]
fn a_resolved_conflict_can_be_continued() {
    let repo = two_branches("op-continue");
    repo.write("a.txt", b"3\n");
    repo.commit();
    let side = at(&repo, "side");
    let e = run(repo.path(), &Op::CherryPick(side)).unwrap_err();
    assert!(e.message.contains("横幅"), "{}", e.message);
    assert!(!e.message.contains("hint:"), "{}", e.message);
    // 还有冲突：不做，也不动仓库
    assert!(run(repo.path(), &Op::Continue("cherry-pick")).is_err());
    repo.write("a.txt", b"both\n");
    repo.git(&["add", "a.txt"]);
    let done = run(repo.path(), &Op::Continue("cherry-pick")).unwrap();
    assert_eq!(done.head, at(&repo, "main"));
    assert_eq!(done.next_conflicts, 0);
    assert_eq!(repo::state(repo.path()).unwrap(), "normal");
}

#[test]
fn continuing_a_rebase_reports_the_next_conflict() {
    let repo = two_branches("op-continue-next");
    repo.write("a.txt", b"3\n");
    repo.commit();
    repo.git(&["checkout", "-q", "side"]);
    repo.write("a.txt", b"4\n");
    repo.commit();
    let rebase = std::process::Command::new("git")
        .current_dir(&repo.0)
        .args(["rebase", "-q", "main"])
        .output()
        .unwrap();
    assert!(!rebase.status.success());
    repo.write("a.txt", b"first\n");
    repo.git(&["add", "a.txt"]);
    let done = run(repo.path(), &Op::Continue("rebase")).unwrap();
    assert_eq!(done.next_conflicts, 1);
    assert_eq!(repo::state(repo.path()).unwrap(), "rebase");
}

#[test]
fn aborting_puts_everything_back_and_only_for_the_operation_that_was_asked_about() {
    let repo = two_branches("op-abort");
    repo.write("a.txt", b"3\n");
    repo.commit();
    let (main, side) = (at(&repo, "main"), at(&repo, "side"));
    assert!(run(repo.path(), &Op::CherryPick(side.clone())).is_err());
    let abort = stopped_plan(&repo, "cherry-pick");
    assert_eq!(run(repo.path(), &abort).unwrap().head, main);
    assert_eq!(std::fs::read(repo.0.join("a.txt")).unwrap(), b"3\n");
    // 框还开着，别处已经提交过、又撞上了另一次
    repo.write("a.txt", b"5\n");
    repo.commit();
    assert!(run(repo.path(), &Op::CherryPick(side)).is_err());
    assert_eq!(
        run(repo.path(), &abort).unwrap_err().code,
        "operation_changed"
    );
    assert_eq!(repo::state(repo.path()).unwrap(), "cherry-pick");
}

/// 合并解好了、只差提交时切走或 stash，git 会照做，同时忘掉正在合并。
#[test]
fn leaving_a_resolved_merge_is_refused() {
    let repo = two_branches("op-leave-merge");
    repo.git(&["checkout", "-q", "-b", "third"]);
    repo.write("c.txt", b"c\n");
    repo.commit();
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["merge", "-q", "--no-ff", "--no-commit", "third"]);
    for op in [
        Op::Checkout(Target::Branch("side".into())),
        Op::StashPush { untracked: true },
    ] {
        let e = run(repo.path(), &op).unwrap_err();
        assert!(e.message.contains("merge"), "{op:?} {}", e.message);
    }
    assert!(!at(&repo, "MERGE_HEAD").is_empty());
}

/// 收尾针对的是正停着的那一次，等一会儿再试可能已经是另一次了。
#[test]
fn finishing_is_never_kept_for_a_retry() {
    assert!(Op::Continue("merge").finishes());
    assert!(!Op::Checkout(Target::Branch("side".into())).finishes());
    assert!(Op::Continue("merge").exclusive());
}
