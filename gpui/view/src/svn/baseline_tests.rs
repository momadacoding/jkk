#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use jkk_core::engine::svn_health::Health;
use jkk_core::engine::svn_init::RebuildReport;
use jkk_core::engine::svn_mismatch::BaselineMismatch;
use jkk_core::engine::svn_sync::{BaseMapSummary, SyncStatus, SyncVerdict};

use super::*;
use crate::svn::banner;

fn status(verdict: SyncVerdict) -> SyncStatus {
    SyncStatus {
        verdict,
        ..crate::svn::tests::status(SyncVerdict::InSync)
    }
}

fn facts(verdict: SyncVerdict) -> Facts {
    Facts {
        status: Some(status(verdict)),
        ..Facts::default()
    }
}

fn advanced() -> SyncVerdict {
    SyncVerdict::ExternallyAdvanced {
        changed: vec![],
        added: vec![],
        removed: vec!["Code/A.cs".into()],
    }
}

fn pinned() -> SyncVerdict {
    SyncVerdict::PinnedReset {
        node_rev: 1,
        baseline_rev: 2,
        external: "Lib".into(),
    }
}

fn diverged() -> SyncVerdict {
    SyncVerdict::Diverged {
        node_rev: 1,
        baseline_rev: 2,
    }
}

fn hit(files: &[&str], total: usize, truncated: bool) -> BaselineMismatch {
    BaselineMismatch {
        files: files.iter().map(ToString::to_string).collect(),
        total,
        truncated,
    }
}

#[test]
fn files_are_compared_only_when_everything_else_is_settled() {
    let fine = facts(SyncVerdict::InSync);
    assert!(mismatch_applies(&fine));
    // 还没有结论：打开之前 TortoiseSVN 可能刚更新过
    assert!(!mismatch_applies(&Facts::default()));
    for verdict in [advanced(), pinned(), diverged()] {
        assert!(!mismatch_applies(&facts(verdict)));
    }
    let mut behind = fine.clone();
    behind.status.as_mut().unwrap().head_behind_base = true;
    assert!(!mismatch_applies(&behind));
    let old = Facts {
        old_eol: true,
        ..fine.clone()
    };
    assert!(!mismatch_applies(&old));
    let running = Facts {
        sync: Sync::Running(None),
        ..fine
    };
    assert!(!mismatch_applies(&running));
}

#[test]
fn a_mismatch_is_shown_only_while_it_still_applies() {
    let mut f = facts(SyncVerdict::InSync);
    assert_eq!(banner(&f, 0), None);
    f.mismatch = Some(hit(&["Code/A.cs"], 1, false));
    let b = banner(&f, 0).unwrap();
    assert!(b.title.contains("有 1 个文件"), "{}", b.title);
    assert_eq!(b.files, ["Code/A.cs"]);
    assert_eq!(b.actions[0].0, Action::Check);
    // 结论先变了，上次查到的不算数
    f.status = Some(status(advanced()));
    assert_eq!(banner(&f, 0).unwrap().actions[0].0, Action::Follow);
}

#[test]
fn a_mismatch_says_when_the_list_is_not_complete() {
    let b = mismatch_banner(&hit(&["a", "b"], 70, false));
    assert!(b.detail.contains("前 2 个"));
    assert!(!mismatch_banner(&hit(&["a"], 1, false))
        .detail
        .contains("只列出"));
    let b = mismatch_banner(&hit(&["a"], 1, true));
    assert!(b.title.contains("至少 1"), "{}", b.title);
}

#[test]
fn only_files_that_were_really_checked_are_cleared() {
    let shown = ["Code/A.cs".to_string()];
    let verified = |unverified: &[&str]| Health::Verified {
        rev: 3,
        unverified: unverified.iter().map(ToString::to_string).collect(),
    };
    assert!(cleared(&verified(&[]), &shown));
    assert!(cleared(&verified(&["Code/B.cs"]), &shown));
    assert!(!cleared(&verified(&["Code/A.cs"]), &shown));
    // 不是从横幅上点的
    assert!(!cleared(&verified(&[]), &[]));
    let lying = Health::Lying {
        files: vec!["Code/B.cs".into()],
    };
    assert!(!cleared(&lying, &shown));
    let offline = Health::NotChecked {
        reason: "offline".into(),
    };
    assert!(!cleared(&offline, &shown));
}

#[test]
fn a_manual_check_waits_for_what_would_make_it_wrong() {
    for verdict in [SyncVerdict::InSync, pinned(), diverged()] {
        assert_eq!(check_blocked(&facts(verdict)), None);
    }
    // 还没有结论也能点
    assert_eq!(check_blocked(&Facts::default()), None);
    assert!(check_blocked(&facts(advanced())).unwrap().contains("跟进"));
    let mut f = Facts {
        baseline_missing: true,
        ..Facts::default()
    };
    assert!(check_blocked(&f).unwrap().contains("svn/base"));
    // 有结论说明基线读得到
    f.status = Some(status(SyncVerdict::InSync));
    assert_eq!(check_blocked(&f), None);
    f.old_eol = true;
    assert!(check_blocked(&f).unwrap().contains("行尾"));
    f.sync = Sync::Running(None);
    assert!(check_blocked(&f).unwrap().contains("同步"));
}

#[test]
fn every_broken_baseline_has_its_way_out_on_the_banner() {
    let actions = |f: &Facts| -> Vec<Action> {
        let b = banner(f, 0).unwrap();
        assert!(!b.todo.contains("正式版"));
        b.actions.iter().map(|(a, _)| *a).collect()
    };
    let missing = Facts {
        baseline_missing: true,
        ..Facts::default()
    };
    assert_eq!(actions(&missing), [Action::Rebuild]);
    let mut old = facts(SyncVerdict::InSync);
    old.old_eol = true;
    assert_eq!(actions(&old), [Action::MigrateEol]);
    assert_eq!(
        actions(&facts(diverged())),
        [Action::Rebuild, Action::Check]
    );
    // 这时重建会把旧内容录成新的
    assert_eq!(actions(&facts(pinned())), [Action::Check]);
}

#[test]
fn a_moved_working_copy_is_not_a_wrong_baseline() {
    assert!(not_the_baseline(&advanced()).unwrap().contains("跟进"));
    assert!(not_the_baseline(&pinned()).unwrap().contains("更新回来"));
    assert_eq!(not_the_baseline(&SyncVerdict::InSync), None);
    assert_eq!(not_the_baseline(&diverged()), None);
    assert!(rebuild_refused(&pinned()).is_some());
    assert_eq!(rebuild_refused(&diverged()), None);
}

#[test]
fn migrating_says_what_moves_and_what_is_taken_over() {
    let c = ask_migrate();
    assert!(c.message.contains("工作目录里的文件一个都不会动"));
    assert!(c.message.contains("工作分支和暂存区会跟着新基线前移"));
    assert!(c.warning.unwrap().contains("attributes.bak"));
    assert_eq!(ask_rebuild(true).warning, None);
    let c = ask_rebuild(false);
    assert!(c.warning.unwrap().contains("reflog"));
    assert!(c.message.contains("你的分支也不动"));
}

#[test]
fn a_rebuild_that_was_not_verified_asks_for_attention() {
    let report = |health| RebuildReport {
        node_rev: 7,
        old_baseline: "abc123".into(),
        new_baseline: "def456".into(),
        health,
        base: BaseMapSummary {
            floor: 7,
            newer: 2,
            gone: 0,
        },
    };
    let fine = rebuilt(&report(Health::Verified {
        rev: 7,
        unverified: vec![],
    }));
    assert!(!fine.attention);
    assert!(fine.title.contains("r7"));
    let text = fine.sheet.unwrap().plain();
    assert!(text.contains("另有 2 个文件") && text.contains("abc123"));
    let offline = Health::NotChecked {
        reason: "offline".into(),
    };
    let unsure = rebuilt(&RebuildReport {
        old_baseline: String::new(),
        ..report(offline)
    });
    assert!(unsure.attention);
    let text = unsure.sheet.unwrap().plain();
    assert!(text.contains("offline") && !text.contains("旧基线"));
}
