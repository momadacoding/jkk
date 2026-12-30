#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use jkk_core::engine::svn_config::BASELINE_BRANCH;
use jkk_core::engine::svn_follow_mark::{mark_path, wc_db_stamps};
use jkk_core::engine::svn_journal::{self, Flow, Journal, Phase};
use jkk_core::engine::svn_lock;
use jkk_core::engine::svn_sync::SyncVerdict;
use jkk_view::graph::standing::OnDisk;
use jkk_view::svn::Sync;

// gpui 也有一个叫 test 的宏，不能整个引进来
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{check, mark, on_disk, read_sync, Checked, DiskRead, DiskState, Known, Writing};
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

/// git 不管的文件自己提交了：git 管的都没动，但工作副本里已经有那个 revision。
#[test]
fn files_git_ignores_count_towards_what_is_on_disk() {
    let svn = SvnRepo::new("state-disk");
    let repo = svn.wc.path();
    let first = check(repo, None).known.unwrap();
    let disk = || match on_disk(repo, &wc_db_stamps(repo).unwrap()) {
        DiskRead::Done(disk) => disk,
        other => panic!("{other:?}"),
    };
    let before = disk();
    assert_eq!(before.low, before.high);
    std::fs::write(svn.wc.0.join("pic.png"), "png").unwrap();
    svn.svn(&["add", "-q", "pic.png"]);
    svn.svn(&["commit", "-q", "-m", "art", "pic.png"]);
    let after = check(repo, Some(first.clone()));
    assert!(after.fresh);
    assert_eq!(*verdict(&after), SyncVerdict::InSync);
    let now = disk();
    assert_eq!((now.low, now.high), (before.low, before.high + 1));
    // 按旧样子去读：途中变过，不算数
    let old = &first.inputs.as_ref().unwrap().wc_dbs;
    assert_eq!(on_disk(repo, old), DiskRead::Later);
    // 同步开始了：让给它，不记成「读不出来」
    let _sync = svn_lock::acquire(repo, "op").unwrap();
    assert_eq!(on_disk(repo, &wc_db_stamps(repo).unwrap()), DiskRead::Later);
}

/// 刚开机磁盘慢，读超时了：下次再读，但不会没完没了。
#[test]
fn a_slow_read_is_tried_again_but_not_forever() {
    let done = |low| DiskRead::Done(OnDisk { low, high: low });
    let mut state = DiskState::after(None, vec![], DiskRead::Failed);
    assert!(!state.as_ref().unwrap().settled());
    // 让给同步的不算
    for _ in 0..5 {
        state = DiskState::after(state, vec![], DiskRead::Later);
    }
    assert!(!state.as_ref().unwrap().settled());
    let read = DiskState::after(state, vec![], done(3)).unwrap();
    assert!(read.settled() && read.disk.is_some());
    let mut state = None;
    for _ in 0..3 {
        state = DiskState::after(state, vec![], DiskRead::Failed);
    }
    assert!(state.unwrap().settled());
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

#[test]
fn a_working_copy_being_written_is_left_alone_until_it_settles() {
    let svn = SvnRepo::new("state-writing");
    let repo = svn.wc.path();
    let known = check(repo, None).known.unwrap();
    let mut locked = Known::clone(&known);
    locked.status.verdict = SyncVerdict::WcLocked {
        dirs: vec!["Code".into()],
    };
    svn.mate_commits("theirs");
    svn.update();

    let waiting = check(repo, Some(Arc::new(locked)));
    assert!(!waiting.fresh);
    assert!(matches!(verdict(&waiting), SyncVerdict::WcLocked { .. }));
    // 又写了一次：重新开始等
    let mut known = Known::clone(waiting.known.as_ref().unwrap());
    let long_ago = Instant::now().checked_sub(Duration::from_secs(9)).unwrap();
    known.writing.as_mut().unwrap().since = long_ago;
    svn.mate_commits("more");
    svn.update();
    assert!(!check(repo, Some(Arc::new(known.clone()))).fresh);
    // 停稳了：重新核对
    let still = check(repo, Some(Arc::new(known))).known.unwrap();
    let dbs = still.writing.as_ref().unwrap().dbs.clone();
    let settled = Known {
        writing: Some(Writing {
            dbs,
            since: long_ago,
        }),
        ..Known::clone(&still)
    };
    let done = check(repo, Some(Arc::new(settled)));
    assert!(done.fresh);
    assert!(matches!(
        verdict(&done),
        SyncVerdict::ExternallyAdvanced { .. }
    ));
}

#[test]
fn no_mark_is_written_while_someone_is_syncing() {
    let svn = SvnRepo::new("state-mark-sync");
    let repo = svn.wc.path();
    let known = check(repo, None).known.unwrap();
    let _ = std::fs::remove_file(mark_path(repo));
    let lock = svn_lock::acquire(repo, "op").unwrap();
    mark(repo, &known);
    assert!(!mark_path(repo).exists());
    drop(lock);
    let journal = Journal {
        opid: "op".into(),
        started_at: 1,
        ..Journal::default()
    };
    svn_journal::write(repo, &journal).unwrap();
    mark(repo, &known);
    assert!(!mark_path(repo).exists());
}
