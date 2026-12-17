#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 按组提交（计划 `2026-12-17-svn-group-commit-pr1.md`）。
//!
//! fixture 与 `svn_follow_hooks.rs` 相同：wc1 是「你」（混合仓库，白名单 `Code/`），wc2 是同事。
//! `Code/A.cs` 先放 30 行进 SVN 并跟进，作为基线；两组改动都落在这个文件里。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_follow::fault;
use app_lib::engine::svn_follow::{follow, FollowOutcome};
use app_lib::engine::svn_group_commit::{
    compute_target, group_candidates, preview_group_commit, Blocker, Change, GroupCommitPreview,
    Target,
};
use app_lib::engine::svn_journal::{self, Journal};
#[cfg(windows)]
use app_lib::engine::svn_lock;
use app_lib::engine::tsvn_hooks::HookHealth;
use svn_fixtures::{hybrid_with_colleague, svn_cmd, SvnFixture};

const F: &str = "Code/A.cs";

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args).unwrap().trim().to_string()
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    let p = fx.wc().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}
fn commit_all(fx: &SvnFixture, msg: &str) -> String {
    git(fx, &["add", "-A"]);
    git(fx, &["commit", "-qm", msg]);
    git(fx, &["rev-parse", "HEAD"])
}
fn lines(n: usize) -> Vec<String> {
    (1..=n).map(|i| i.to_string()).collect()
}
fn text(v: &[String]) -> String {
    v.iter().map(|l| format!("{l}\n")).collect()
}
fn edit(base: &[String], at: &[(usize, &str)]) -> Vec<String> {
    let mut v = base.to_vec();
    for (i, s) in at {
        v[i - 1] = s.to_string();
    }
    v
}

/// 30 行的 `Code/A.cs` 进 SVN 并跟进。
fn seeded() -> (SvnFixture, Vec<String>) {
    let fx = hybrid_with_colleague();
    let base = lines(30);
    write(&fx, F, &text(&base));
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "seed", "--non-interactive", "--", F],
    );
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
    match follow(&fx.wc_str(), "seed").unwrap() {
        FollowOutcome::Done { .. } => {}
        other => panic!("seed 跟进应当 Done：{other:?}"),
    }
    (fx, base)
}

/// A 改第 2、3 行，B 改第 25 行，各一个提交。返回 (fx, base, a 的 oid, b 的 oid)。
fn two_groups() -> (SvnFixture, Vec<String>, String, String) {
    let (fx, base) = seeded();
    let a = edit(&base, &[(2, "A2"), (3, "A3")]);
    write(&fx, F, &text(&a));
    let ca = commit_all(&fx, "[featureA] a");
    write(&fx, F, &text(&edit(&a, &[(25, "B25")])));
    let cb = commit_all(&fx, "[featureB] b");
    (fx, base, ca, cb)
}

fn baseline(fx: &SvnFixture) -> String {
    git(fx, &["rev-parse", "svn/base"])
}
fn head(fx: &SvnFixture) -> String {
    git(fx, &["rev-parse", "HEAD"])
}
fn target(fx: &SvnFixture, sel: &[&str]) -> app_lib::error::Result<Target> {
    let sel: Vec<String> = sel.iter().map(|s| s.to_string()).collect();
    compute_target(&fx.wc_str(), &baseline(fx), &head(fx), &sel)
}

// —— 候选 ——

#[test]
fn candidates_list_commits_after_baseline_in_order() {
    let (fx, _, ca, cb) = two_groups();
    let c = group_candidates(&fx.wc_str()).unwrap();
    let got: Vec<(&str, &str)> = c
        .iter()
        .map(|c| (c.oid.as_str(), c.summary.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![(ca.as_str(), "[featureA] a"), (cb.as_str(), "[featureB] b")]
    );
    assert!(c.iter().all(|c| !c.local_only && !c.merge));
}

#[test]
fn candidates_mark_local_only() {
    let (fx, _) = seeded();
    write(&fx, "Code/B.cs", "debug\n");
    git(&fx, &["add", "-A"]);
    git(
        &fx,
        &["commit", "-qm", "[featureA] 调试\n\nLocal-Only: true"],
    );
    let c = group_candidates(&fx.wc_str()).unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].local_only);
}

#[test]
fn candidates_are_empty_on_the_baseline() {
    let (fx, _) = seeded();
    assert!(group_candidates(&fx.wc_str()).unwrap().is_empty());
}

#[test]
fn candidates_refuse_a_branch_behind_the_baseline() {
    let (fx, _) = seeded();
    // 让分支落在基线之前：基线往前走一步，分支不动
    let old = head(&fx);
    fx.colleague_commits("Code/B.cs", "b2\n");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
    follow(&fx.wc_str(), "f").unwrap();
    git(&fx, &["checkout", "-q", "-b", "old", &old]);
    let e = group_candidates(&fx.wc_str()).unwrap_err();
    assert_eq!(e.code, "svn_group_behind_baseline");
}

// —— T / F ——

#[test]
fn target_of_one_group_contains_only_its_hunks() {
    let (fx, base, ca, _) = two_groups();
    match target(&fx, &[&ca]).unwrap() {
        Target::Tree { tree, changes, .. } => {
            let t = git(&fx, &["show", &format!("{tree}:{F}")]);
            assert_eq!(
                format!("{t}\n"),
                text(&edit(&base, &[(2, "A2"), (3, "A3")]))
            );
            assert_eq!(
                changes,
                vec![Change {
                    status: "M".into(),
                    path: F.into()
                }]
            );
        }
        other => panic!("应当算出树：{other:?}"),
    }
}

#[test]
fn target_of_the_later_group_alone_skips_the_earlier_one() {
    let (fx, base, _, cb) = two_groups();
    match target(&fx, &[&cb]).unwrap() {
        Target::Tree { tree, .. } => {
            let t = git(&fx, &["show", &format!("{tree}:{F}")]);
            assert_eq!(format!("{t}\n"), text(&edit(&base, &[(25, "B25")])));
        }
        other => panic!("应当算出树：{other:?}"),
    }
}

#[test]
fn selection_order_does_not_matter() {
    let (fx, _, ca, cb) = two_groups();
    let a = target(&fx, &[&ca, &cb]).unwrap();
    let b = target(&fx, &[&cb, &ca]).unwrap();
    let tree = |t: &Target| match t {
        Target::Tree { tree, .. } => tree.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(tree(&a), tree(&b));
    assert_eq!(tree(&a), git(&fx, &["rev-parse", "HEAD^{tree}"]));
}

#[test]
fn target_conflict_when_s_edits_lines_added_by_u() {
    // U 先在第 10 行后插一行，S 再改这一行：S 单独放到基线上没有那一行可改
    let (fx, base) = seeded();
    let mut u = base.clone();
    u.insert(10, "U-new".into());
    write(&fx, F, &text(&u));
    commit_all(&fx, "[featureB] 加一行");
    let mut s = u.clone();
    s[10] = "S-changed".into();
    write(&fx, F, &text(&s));
    let cs = commit_all(&fx, "[featureA] 改 B 加的那一行");
    match target(&fx, &[&cs]).unwrap() {
        Target::Conflict { commit, files } => {
            assert_eq!(commit, cs);
            assert_eq!(files, vec![F.to_string()]);
        }
        other => panic!("应当冲突（L0）：{other:?}"),
    }
}

#[test]
fn target_conflict_when_s_and_u_touch_adjacent_lines() {
    // 设计 §10 用例 3：git 把相邻行当冲突，没有真依赖也拦（安全方向的误报）
    let (fx, base) = seeded();
    write(&fx, F, &text(&edit(&base, &[(10, "U10")])));
    commit_all(&fx, "[featureB] u");
    write(&fx, F, &text(&edit(&base, &[(10, "U10"), (11, "S11")])));
    let cs = commit_all(&fx, "[featureA] s");
    assert!(matches!(
        target(&fx, &[&cs]).unwrap(),
        Target::Conflict { .. }
    ));
}

#[test]
fn net_empty_group_yields_no_changes() {
    // 一组里先改后改回：T == 基线
    let (fx, base) = seeded();
    write(&fx, F, &text(&edit(&base, &[(5, "x")])));
    let c1 = commit_all(&fx, "[featureA] 改");
    write(&fx, F, &text(&base));
    let c2 = commit_all(&fx, "[featureA] 改回");
    match target(&fx, &[&c1, &c2]).unwrap() {
        Target::Tree { tree, changes, .. } => {
            assert!(changes.is_empty(), "{changes:?}");
            assert_eq!(tree, git(&fx, &["rev-parse", "svn/base^{tree}"]));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn added_and_deleted_files_are_listed_with_their_status() {
    let (fx, _) = seeded();
    write(&fx, "Code/New.cs", "new\n");
    std::fs::remove_file(fx.wc().join("Code/B.cs")).unwrap();
    let c = commit_all(&fx, "[featureA] 加一个删一个");
    match target(&fx, &[&c]).unwrap() {
        Target::Tree { changes, .. } => assert_eq!(
            changes,
            vec![
                Change {
                    status: "D".into(),
                    path: "Code/B.cs".into()
                },
                Change {
                    status: "A".into(),
                    path: "Code/New.cs".into()
                },
            ]
        ),
        other => panic!("{other:?}"),
    }
}

// —— 选择不合法 ——

#[test]
fn empty_selection_is_rejected() {
    let (fx, _, _, _) = two_groups();
    assert_eq!(
        target(&fx, &[]).unwrap_err().code,
        "svn_group_empty_selection"
    );
}

#[test]
fn selected_outside_range_is_rejected() {
    let (fx, _, _, _) = two_groups();
    let base = baseline(&fx);
    assert_eq!(
        target(&fx, &[&base]).unwrap_err().code,
        "svn_group_unknown_commit"
    );
}

#[test]
fn selected_local_only_is_rejected() {
    let (fx, _) = seeded();
    write(&fx, "Code/B.cs", "debug\n");
    git(&fx, &["add", "-A"]);
    git(
        &fx,
        &["commit", "-qm", "[featureA] 调试\n\nLocal-Only: true"],
    );
    let c = head(&fx);
    assert_eq!(target(&fx, &[&c]).unwrap_err().code, "svn_group_local_only");
}

// —— 预检 ——

fn preview(fx: &SvnFixture, sel: &[&str]) -> GroupCommitPreview {
    let sel: Vec<String> = sel.iter().map(|s| s.to_string()).collect();
    preview_group_commit(&fx.wc_str(), &sel).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}
fn kinds(p: &GroupCommitPreview) -> Vec<String> {
    p.blockers
        .iter()
        .map(|b| {
            serde_json::to_value(b).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}
fn follow_now(fx: &SvnFixture) {
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
    match follow(&fx.wc_str(), "f").unwrap() {
        FollowOutcome::Done { .. } => {}
        other => panic!("跟进应当 Done：{other:?}"),
    }
}

#[test]
fn preview_ok_lists_the_files_with_both_blobs() {
    let (fx, _, ca, _) = two_groups();
    let p = preview(&fx, &[&ca]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    assert_eq!(p.branch, "work");
    assert_eq!(p.files.len(), 1);
    let f = &p.files[0];
    assert_eq!((f.path.as_str(), f.status.as_str()), (F, "M"));
    assert_eq!(f.head_blob, git(&fx, &["rev-parse", &format!("HEAD:{F}")]));
    let tree = p.target_tree.clone().unwrap();
    assert_eq!(
        f.target_blob,
        git(&fx, &["rev-parse", &format!("{tree}:{F}")])
    );
}

#[test]
fn preview_ok_for_a_mixed_revision_working_copy() {
    // 设计 §10 用例 12：同事改了 B.cs，只更新 B.cs 并跟进，基线是混合版本；A.cs 一致，照常可以提交
    let (fx, _, _, _) = two_groups();
    fx.colleague_commits("Code/B.cs", "b2\n");
    svn_cmd(
        &fx.wc(),
        &["update", "--non-interactive", "--", "Code/B.cs"],
    );
    follow_now(&fx);
    let cand = group_candidates(&fx.wc_str()).unwrap();
    let ca = cand.iter().find(|c| c.summary == "[featureA] a").unwrap();
    let p = preview(&fx, &[&ca.oid]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
}

#[test]
fn preview_ok_for_an_added_file() {
    let (fx, _) = seeded();
    write(&fx, "Code/New.cs", "new\n");
    let c = commit_all(&fx, "[featureA] 新文件");
    let p = preview(&fx, &[&c]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    assert_eq!(p.files[0].status, "A");
}

#[test]
fn baseline_behind_when_tortoisesvn_committed_the_file_and_follow_has_not_run() {
    // 设计 §10 用例 13 的前半：工作副本里 A.cs 的 revision 比基线记的新
    let (fx, _, ca, _) = two_groups();
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "tortoise", "--non-interactive", "--", F],
    );
    let p = preview(&fx, &[&ca]);
    assert!(
        p.blockers.contains(&Blocker::BaselineBehind {
            files: vec![F.to_string()]
        }),
        "{:?}",
        p.blockers
    );
}

#[test]
fn baseline_behind_when_the_added_file_is_already_versioned() {
    let (fx, _) = seeded();
    write(&fx, "Code/New.cs", "new\n");
    let c = commit_all(&fx, "[featureA] 新文件");
    // TortoiseSVN 已经把它提交了，跟进没跑：基线里没有它，工作副本里它已经受控
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", "Code/New.cs"]);
    svn_cmd(
        &fx.wc(),
        &[
            "commit",
            "-m",
            "t",
            "--non-interactive",
            "--",
            "Code/New.cs",
        ],
    );
    let p = preview(&fx, &[&c]);
    assert!(
        p.blockers.contains(&Blocker::BaselineBehind {
            files: vec!["Code/New.cs".to_string()]
        }),
        "{:?}",
        p.blockers
    );
}

#[test]
fn stale_when_colleague_changed_the_file() {
    let (fx, _, ca, _) = two_groups();
    fx.colleague_commits(F, "colleague\n");
    let p = preview(&fx, &[&ca]);
    assert_eq!(
        p.blockers,
        vec![Blocker::Stale {
            files: vec![F.to_string()]
        }]
    );
}

#[test]
fn dirty_when_disk_differs_from_head() {
    let (fx, _, ca, _) = two_groups();
    let mut t = std::fs::read_to_string(fx.wc().join(F)).unwrap();
    t.push_str("uncommitted\n");
    write(&fx, F, &t);
    let p = preview(&fx, &[&ca]);
    assert_eq!(
        p.blockers,
        vec![Blocker::Dirty {
            files: vec![F.to_string()]
        }]
    );
}

#[test]
fn dirty_when_the_file_is_missing_on_disk() {
    let (fx, _, ca, _) = two_groups();
    std::fs::remove_file(fx.wc().join(F)).unwrap();
    let p = preview(&fx, &[&ca]);
    assert_eq!(kinds(&p), vec!["dirty"]);
}

#[test]
fn unsupported_on_delete() {
    let (fx, _) = seeded();
    std::fs::remove_file(fx.wc().join("Code/B.cs")).unwrap();
    let c = commit_all(&fx, "[featureA] 删");
    let p = preview(&fx, &[&c]);
    assert_eq!(
        p.blockers,
        vec![Blocker::Unsupported {
            files: vec!["Code/B.cs".to_string()]
        }]
    );
}

#[test]
fn unsupported_when_a_later_commit_deleted_the_file() {
    // S 改了 B.cs，U 之后把它删了：HEAD 里没有，写回无从写起
    let (fx, _) = seeded();
    write(&fx, "Code/B.cs", "s\n");
    let c = commit_all(&fx, "[featureA] 改 B");
    std::fs::remove_file(fx.wc().join("Code/B.cs")).unwrap();
    commit_all(&fx, "[featureB] 删 B");
    let p = preview(&fx, &[&c]);
    assert_eq!(kinds(&p), vec!["unsupported"]);
}

#[test]
fn no_changes_when_group_is_net_empty() {
    let (fx, base) = seeded();
    write(&fx, F, &text(&edit(&base, &[(5, "x")])));
    let c1 = commit_all(&fx, "[featureA] 改");
    write(&fx, F, &text(&base));
    let c2 = commit_all(&fx, "[featureA] 改回");
    let p = preview(&fx, &[&c1, &c2]);
    assert_eq!(p.blockers, vec![Blocker::NoChanges]);
    assert!(p.files.is_empty());
}

#[test]
fn text_conflict_is_reported_with_the_commit() {
    let (fx, base) = seeded();
    write(&fx, F, &text(&edit(&base, &[(10, "U10")])));
    commit_all(&fx, "[featureB] u");
    write(&fx, F, &text(&edit(&base, &[(10, "U10"), (11, "S11")])));
    let cs = commit_all(&fx, "[featureA] s");
    let p = preview(&fx, &[&cs]);
    assert_eq!(
        p.blockers,
        vec![Blocker::TextConflict {
            commit: cs,
            files: vec![F.to_string()]
        }]
    );
    assert!(p.target_tree.is_none());
}

#[test]
fn eol_rule_missing_is_a_blocker() {
    let (fx, _, ca, _) = two_groups();
    std::fs::remove_file(fx.wc().join(".git/info/attributes")).unwrap();
    let p = preview(&fx, &[&ca]);
    assert!(
        kinds(&p).contains(&"eolRuleMissing".to_string()),
        "{:?}",
        p.blockers
    );
}

#[test]
fn outside_whitelist_is_a_blocker() {
    let (fx, _) = seeded();
    std::fs::create_dir_all(fx.wc().join("Art")).unwrap();
    write(&fx, "Art/y.cs", "y\n");
    git(&fx, &["add", "-f", "Art/y.cs"]);
    git(&fx, &["commit", "-qm", "[featureA] 白名单外"]);
    let c = head(&fx);
    let p = preview(&fx, &[&c]);
    assert_eq!(
        p.blockers,
        vec![Blocker::OutsideWhitelist {
            files: vec!["Art/y.cs".to_string()]
        }]
    );
}

#[test]
fn blocked_while_journal_exists() {
    let (fx, _, ca, _) = two_groups();
    svn_journal::write(
        &fx.wc_str(),
        &Journal {
            opid: "x".into(),
            ..Journal::default()
        },
    )
    .unwrap();
    let e = preview_group_commit(&fx.wc_str(), &[ca]).unwrap_err();
    assert_eq!(e.code, "svn_group_unfinished");
}

// 只有 Windows 上锁有跨进程语义；别的平台 `svn_lock::probe` 恒为 Free（模块文档）
#[cfg(windows)]
#[test]
fn blocked_while_the_sync_lock_is_held() {
    let (fx, _, ca, _) = two_groups();
    let _l = svn_lock::acquire(&fx.wc_str(), "someone").unwrap();
    assert!(preview_group_commit(&fx.wc_str(), &[ca]).is_err());
}

#[test]
fn blocked_while_git_rebasing() {
    let (fx, _, ca, _) = two_groups();
    std::fs::create_dir_all(fx.wc().join(".git/rebase-merge")).unwrap();
    let e = preview_group_commit(&fx.wc_str(), &[ca]).unwrap_err();
    assert_eq!(e.code, "svn_group_git_busy");
}

#[test]
fn blocked_on_detached_head() {
    let (fx, _, ca, _) = two_groups();
    git(&fx, &["checkout", "-q", "--detach"]);
    assert!(preview_group_commit(&fx.wc_str(), &[ca]).is_err());
}
