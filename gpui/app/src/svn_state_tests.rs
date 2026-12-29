#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use jkk_core::engine::svn_config::BASELINE_BRANCH;
use jkk_core::engine::svn_follow_mark::mark_path;
use jkk_core::engine::svn_journal::{self, Flow, Journal, Phase};
use jkk_core::engine::svn_lock;
use jkk_core::engine::svn_sync::SyncVerdict;
use jkk_view::svn::Sync;

// gpui 也有一个叫 test 的宏，不能整个引进来
use super::{check, mark, read_sync, Checked};
use crate::test_repo::SvnRepo;

fn verdict(c: &Checked) -> &SyncVerdict {
    &c.facts.status.as_ref().unwrap().verdict
}

#[test]
fn it_checks_again_only_when_something_it_depends_on_changed() {
    let svn = SvnRepo::new("state-again");
    let repo = svn.wc.path();
    let first = check(repo, None);
    assert!(first.fresh);
    assert_eq!(*verdict(&first), SyncVerdict::InSync);

    // 存盘、普通提交都不影响结论
    svn.work("mine\n", "mine");
    let same = check(repo, first.known);
    assert!(!same.fresh);
    assert_eq!(*verdict(&same), SyncVerdict::InSync);

    svn.mate_commits("theirs");
    svn.update();
    let moved = check(repo, same.known);
    assert!(moved.fresh);
    let SyncVerdict::ExternallyAdvanced { added, .. } = verdict(&moved) else {
        panic!("{:?}", verdict(&moved));
    };
    assert_eq!(added[0].path, "Code/B.cs");
}

#[test]
fn a_missing_baseline_drops_the_old_verdict() {
    let svn = SvnRepo::new("state-missing");
    let repo = svn.wc.path();
    let first = check(repo, None);
    svn.wc
        .git(&["update-ref", "-d", &format!("refs/heads/{BASELINE_BRANCH}")]);
    let gone = check(repo, first.known);
    assert!(gone.facts.baseline_missing);
    assert!(gone.known.is_none() && gone.facts.status.is_none());
}

#[test]
fn an_unfinished_sync_and_a_running_one_are_told_apart() {
    let svn = SvnRepo::new("state-sync");
    let repo = svn.wc.path();
    assert_eq!(read_sync(repo), Sync::Idle);
    let journal = Journal {
        opid: "op".into(),
        flow: Flow::SyncIn,
        phase: Phase::Stashed,
        started_at: 1,
        ..Journal::default()
    };
    svn_journal::write(repo, &journal).unwrap();
    assert!(matches!(read_sync(repo), Sync::Unfinished(j) if j.opid == "op"));
    let lock = svn_lock::acquire(repo, "op").unwrap();
    let running = check(repo, None);
    assert!(matches!(&running.facts.sync, Sync::Running(Some(h)) if h.opid == "op"));
    // 同步途中不核对
    assert!(!running.fresh && running.facts.status.is_none());
    drop(lock);
    std::fs::write(svn.wc.0.join(".git/mygitclient-sync.json"), "{").unwrap();
    assert!(matches!(read_sync(repo), Sync::Unreadable(_)));
}

#[test]
fn leaving_the_window_marks_only_what_was_checked() {
    let svn = SvnRepo::new("state-mark");
    let repo = svn.wc.path();
    let known = check(repo, None).known.unwrap();
    let marked = || mark_path(repo).exists();
    let _ = std::fs::remove_file(mark_path(repo));
    // 核对之后又更新过：结论已经过时，记下来会晚于外部提交
    svn.mate_commits("theirs");
    svn.update();
    mark(repo, &known);
    assert!(!marked());
    // 核对过，但不是一致
    mark(repo, &check(repo, None).known.unwrap());
    assert!(!marked());

    let clean = SvnRepo::new("state-mark-ok");
    let _ = std::fs::remove_file(mark_path(clean.wc.path()));
    mark(
        clean.wc.path(),
        &check(clean.wc.path(), None).known.unwrap(),
    );
    assert!(mark_path(clean.wc.path()).exists());
}
