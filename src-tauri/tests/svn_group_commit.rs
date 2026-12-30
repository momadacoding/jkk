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
    compute_target, group_candidates, preview_group_commit, resume_group_commit, run_group_commit,
    run_group_commit_probed, Blocker, Change, GroupCandidate, GroupCommitExpect,
    GroupCommitOutcome, GroupCommitPreview, GroupFile, GroupStep, NotRestored, Target,
};
use app_lib::engine::svn_group_record::read_records;
use app_lib::engine::svn_journal::{self, Flow, Journal, Phase};
use app_lib::engine::svn_lock;
use app_lib::engine::tsvn_hooks::HookHealth;
use app_lib::engine::tsvn_inbox::inbox_dir;
use std::process::Command;
use svn_fixtures::{file_url, hybrid_with_colleague, svn_cmd, SvnFixture};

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
fn baseline_behind_when_tortoisesvn_updated_the_file_and_follow_has_not_run() {
    // 计划 Task 2 点名的形态（独立 review 第 2 条：原来只测了 TortoiseSVN 提交）：同事改了第 14 行，
    // 用户在 TortoiseSVN 里只更新了这一个文件，跟进没跑。工作副本里 F 的 revision 比基线新
    let (fx, base, ca, _) = two_groups();
    fx.colleague_commits(F, &text(&edit(&base, &[(14, "colleague14")])));
    svn_cmd(&fx.wc(), &["update", "-q", "--non-interactive", "--", F]);
    assert!(
        disk(&fx, F).contains("colleague14"),
        "svn 把同事的改动合进了磁盘"
    );
    let p = preview(&fx, &[&ca]);
    assert!(
        p.blockers.contains(&Blocker::BaselineBehind {
            files: vec![F.to_string()]
        }),
        "{:?}",
        p.blockers
    );
    assert!(
        !p.blockers
            .iter()
            .any(|b| matches!(b, Blocker::Stale { .. })),
        "更新过就不算过期：{:?}",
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

// —— 提交（Task 3：G0–G5、恢复）——

fn svn_out(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("svn")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "svn {args:?}：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}
fn server_head(fx: &SvnFixture) -> u64 {
    svn_out(
        fx.path(),
        &["info", "--show-item", "revision", &file_url(&fx.repo())],
    )
    .trim()
    .parse()
    .unwrap()
}
fn server_cat(fx: &SvnFixture, rel: &str) -> String {
    svn_out(
        fx.path(),
        &["cat", &format!("{}/{rel}", file_url(&fx.repo()))],
    )
}
/// 第 `rev` 个 revision 改到的路径（仓库内路径，`/` 开头）。
fn changed_paths(fx: &SvnFixture, rev: u64) -> Vec<String> {
    let out = svn_out(
        fx.path(),
        &[
            "log",
            "-v",
            "-q",
            "-r",
            &rev.to_string(),
            &file_url(&fx.repo()),
        ],
    );
    let mut v: Vec<String> = out
        .lines()
        .filter_map(|l| l.trim().split_once(' ').map(|(_, p)| p.trim().to_string()))
        .filter(|p| p.starts_with('/'))
        .collect();
    v.sort();
    v
}
fn disk(fx: &SvnFixture, rel: &str) -> String {
    std::fs::read_to_string(fx.wc().join(rel)).unwrap()
}
fn svn_item(fx: &SvnFixture, rel: &str) -> String {
    let xml = svn_out(&fx.wc(), &["status", "-v", "--xml", "--depth=empty", rel]);
    let at = xml.find("item=\"").map(|i| i + 6).unwrap();
    xml[at..at + xml[at..].find('"').unwrap()].to_string()
}
fn expect_from(p: &GroupCommitPreview, sel: &[&str], msg: &str) -> GroupCommitExpect {
    GroupCommitExpect {
        commits: sel.iter().map(|s| s.to_string()).collect(),
        head: p.head.clone(),
        baseline_oid: p.baseline_oid.clone(),
        target_tree: p.target_tree.clone().unwrap_or_default(),
        files: p.files.iter().map(|f| f.path.clone()).collect(),
        message: msg.into(),
        acknowledged: Vec::new(),
    }
}
fn commit_group(fx: &SvnFixture, sel: &[&str]) -> GroupCommitOutcome {
    let p = preview(fx, sel);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    run_group_commit(&fx.wc_str(), &expect_from(&p, sel, "featureA 做完了"))
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}
fn committed_rev(o: &GroupCommitOutcome) -> u64 {
    match o {
        GroupCommitOutcome::Committed { rev, .. } => *rev,
        other => panic!("应当已提交：{other:?}"),
    }
}
/// `svn/base..HEAD` 的提交说明，从旧到新。
fn branch_subjects(fx: &SvnFixture) -> Vec<String> {
    let out = git(fx, &["log", "--reverse", "--format=%s", "svn/base..HEAD"]);
    out.lines().map(str::to_string).collect()
}
fn tree(fx: &SvnFixture, rev: &str) -> String {
    git(fx, &["rev-parse", &format!("{rev}^{{tree}}")])
}
fn journal(fx: &SvnFixture) -> Option<Journal> {
    svn_journal::read(&fx.wc_str()).unwrap()
}
fn install_rejecting_pre_commit_hook(fx: &SvnFixture) {
    let hooks = fx.repo().join("hooks");
    if cfg!(windows) {
        std::fs::write(
            hooks.join("pre-commit.bat"),
            "@echo off\r\necho rejected by hook 1>&2\r\nexit 1\r\n",
        )
        .unwrap();
    } else {
        let p = hooks.join("pre-commit");
        std::fs::write(&p, "#!/bin/sh\necho rejected by hook >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}
/// 在 `step` 处模拟崩溃：panic 展开时锁的 Drop 照常释放（等同进程死后操作系统放锁）。
fn crash_at(fx: &SvnFixture, sel: &[&str], step: GroupStep) {
    let p = preview(fx, sel);
    let e = expect_from(&p, sel, "crash");
    let wc = fx.wc_str();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_group_commit_probed(&wc, &e, &move |s: GroupStep, _: &str| {
            if s == step {
                panic!("模拟崩溃于 {s:?}");
            }
        })
    }));
    assert!(r.is_err(), "应在 {step:?} 崩溃");
    assert!(!svn_lock::is_held(&fx.wc_str()));
}

#[test]
fn commits_only_group_a_and_keeps_b_on_disk() {
    // 设计 §10 用例 1
    let (fx, base, ca, cb) = two_groups();
    let a = edit(&base, &[(2, "A2"), (3, "A3")]);
    let full = text(&edit(&a, &[(25, "B25")]));
    let head_before = head(&fx);
    let server_before = server_head(&fx);

    let o = commit_group(&fx, &[&ca]);
    let rev = committed_rev(&o);
    assert_eq!(rev, server_before + 1);
    assert_eq!(server_cat(&fx, F), text(&a), "服务器上只有 A");
    assert_eq!(disk(&fx, F), full, "磁盘仍是 A + B");
    let changed = changed_paths(&fx, rev);
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].ends_with(F), "{changed:?}");
    assert!(journal(&fx).is_none());
    assert!(!svn_lock::is_held(&fx.wc_str()));
    if let GroupCommitOutcome::Committed {
        files,
        not_restored,
        ..
    } = &o
    {
        assert_eq!(files, &vec![F.to_string()]);
        assert!(not_restored.is_empty(), "{not_restored:?}");
    }
    // 分支、索引都没动
    assert_eq!(head(&fx), head_before);
    assert_eq!(git(&fx, &["status", "--porcelain"]), "");

    // 跟进之后分支只剩 B，末端树 == 提交前 HEAD
    follow_now(&fx);
    assert_eq!(branch_subjects(&fx), vec!["[featureB] b".to_string()]);
    assert_eq!(tree(&fx, "HEAD"), tree(&fx, &head_before));
    let _ = cb;
}

#[test]
fn record_is_written_with_s_and_f_and_no_tortoise_events() {
    let (fx, _, ca, _) = two_groups();
    let head_before = head(&fx);
    let rev = committed_rev(&commit_group(&fx, &[&ca]));
    let records = read_records(&fx.wc_str());
    assert_eq!(records.len(), 1, "{records:?}");
    let r = &records[0];
    assert_eq!(r.rev, rev);
    assert_eq!(r.paths, vec![F.to_string()]);
    assert_eq!(r.commits, vec![ca.clone()]);
    assert_eq!(r.head, head_before);
    // Task 0：不写 TortoiseSVN 事件
    let events = std::fs::read_dir(inbox_dir(&fx.wc_str()))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(events, 0);
}

#[test]
fn s1_u1_s2_on_one_file() {
    // 设计 §10 用例 16 的「相隔较远」形态；相邻形态靠按组提交记录，在 Task 3b 测
    let (fx, base) = seeded();
    let s1 = edit(&base, &[(2, "S1")]);
    write(&fx, F, &text(&s1));
    let c1 = commit_all(&fx, "[featureA] s1");
    let u1 = edit(&s1, &[(15, "U1")]);
    write(&fx, F, &text(&u1));
    commit_all(&fx, "[featureB] u1");
    write(&fx, F, &text(&edit(&u1, &[(28, "S2")])));
    let c2 = commit_all(&fx, "[featureA] s2");
    let head_before = head(&fx);

    committed_rev(&commit_group(&fx, &[&c1, &c2]));
    assert_eq!(
        server_cat(&fx, F),
        text(&edit(&base, &[(2, "S1"), (28, "S2")]))
    );
    follow_now(&fx);
    assert_eq!(branch_subjects(&fx), vec!["[featureB] u1".to_string()]);
    assert_eq!(tree(&fx, "HEAD"), tree(&fx, &head_before));
}

#[test]
fn external_edit_during_commit_is_not_overwritten() {
    // 设计 §10 用例 6
    let (fx, _, ca, _) = two_groups();
    let p = preview(&fx, &[&ca]);
    let wc = fx.wc();
    let o = run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &move |s: GroupStep, _: &str| {
            if s == GroupStep::Committed {
                std::fs::write(wc.join(F), "external\n").unwrap();
            }
        },
    )
    .unwrap();
    match o {
        GroupCommitOutcome::Committed { not_restored, .. } => {
            assert_eq!(not_restored.len(), 1);
            assert_eq!(not_restored[0].path, F);
            assert_eq!(not_restored[0].head_blob, p.files[0].head_blob);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), "external\n");
    assert!(journal(&fx).is_none());
}

#[test]
fn rejected_commit_restores_disk_and_removes_journal() {
    // 设计 §10 用例 7
    let (fx, _, ca, _) = two_groups();
    let before = disk(&fx, F);
    let server = server_head(&fx);
    install_rejecting_pre_commit_hook(&fx);
    let p = preview(&fx, &[&ca]);
    match run_group_commit(&fx.wc_str(), &expect_from(&p, &[&ca], "m")).unwrap() {
        GroupCommitOutcome::Rejected {
            message,
            not_restored,
        } => {
            assert!(message.contains("rejected by hook"), "{message}");
            assert!(not_restored.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), before);
    assert_eq!(server_head(&fx), server);
    assert!(journal(&fx).is_none());
    assert!(read_records(&fx.wc_str()).is_empty());
    assert_eq!(git(&fx, &["status", "--porcelain"]), "");
}

#[test]
fn write_back_is_byte_identical_with_crlf_and_trailing_blanks() {
    // 换行规则是 `* -text`：CRLF、行尾空格都按字节原样，写 T 与写回都不能改掉它们
    let (fx, base) = seeded();
    let crlf = |v: &[String]| -> String { v.iter().map(|l| format!("{l}\r\n")).collect() };
    write(&fx, F, &crlf(&base));
    let c0 = commit_all(&fx, "[featureA] 换成 CRLF");
    let a = edit(&base, &[(2, "A2")]);
    write(&fx, F, &crlf(&a));
    let ca = commit_all(&fx, "[featureA] a");
    write(&fx, F, &crlf(&edit(&a, &[(25, "B25   ")])));
    commit_all(&fx, "[featureB] b");
    let before = std::fs::read(fx.wc().join(F)).unwrap();
    committed_rev(&commit_group(&fx, &[&c0, &ca]));
    assert_eq!(std::fs::read(fx.wc().join(F)).unwrap(), before);
    assert_eq!(server_cat(&fx, F), crlf(&a));
}

#[test]
fn checkout_filter_that_does_not_round_trip_is_refused_before_touching_disk() {
    // `ident`：磁盘上是 SVN 里的 `$Id$`，git 检出会展开成 `$Id: <oid> $`。照样写 T 交上去，
    // SVN 收到的就是展开过的文本
    let (fx, base) = seeded();
    let attrs = fx.wc().join(".git/info/attributes");
    let mut a = std::fs::read_to_string(&attrs).unwrap();
    a.push_str("*.cs ident\n");
    std::fs::write(&attrs, a).unwrap();
    let mut v = edit(&base, &[(2, "A2")]);
    v[0] = "$Id$".into();
    write(&fx, F, &text(&v));
    let ca = commit_all(&fx, "[featureA] a");
    let p = preview(&fx, &[&ca]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    let before = disk(&fx, F);
    let server = server_head(&fx);
    let e = run_group_commit(&fx.wc_str(), &expect_from(&p, &[&ca], "m")).unwrap_err();
    assert_eq!(e.code, "svn_group_checkout_mismatch", "{}", e.message);
    assert_eq!(disk(&fx, F), before);
    assert_eq!(server_head(&fx), server);
    assert!(journal(&fx).is_none());
}

#[test]
fn crash_after_writing_restores_on_resume() {
    // 设计 §10 用例 8 前半：G2 之后崩溃，服务器确定没变
    let (fx, base, ca, _) = two_groups();
    let before = disk(&fx, F);
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Written);
    let j = journal(&fx).expect("journal 保留");
    assert_eq!((j.flow, j.phase), (Flow::GroupCommit, Phase::GroupWriting));
    assert_eq!(
        disk(&fx, F),
        text(&edit(&base, &[(2, "A2"), (3, "A3")])),
        "磁盘停在 T"
    );
    match resume_group_commit(&fx.wc_str()).unwrap() {
        GroupCommitOutcome::Rejected { not_restored, .. } => assert!(not_restored.is_empty()),
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), before);
    assert_eq!(server_head(&fx), server);
    assert!(journal(&fx).is_none());
}

#[test]
fn crash_after_commit_writes_the_record_on_resume() {
    // 设计 §10 用例 8 后半：提交之后、写回之前崩溃
    let (fx, _, ca, _) = two_groups();
    let before = disk(&fx, F);
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Committed);
    let j = journal(&fx).expect("journal 保留");
    assert_eq!(j.phase, Phase::GroupRestoring);
    assert_eq!(j.committed_rev, Some(server + 1));
    let rev = committed_rev(&resume_group_commit(&fx.wc_str()).unwrap());
    assert_eq!(rev, server + 1);
    assert_eq!(disk(&fx, F), before);
    assert_eq!(read_records(&fx.wc_str()).len(), 1);
    assert!(journal(&fx).is_none());
    assert_eq!(server_head(&fx), server + 1, "恢复不会再提交一次");
}

#[test]
fn crash_before_svn_commit_is_settled_by_asking_the_server() {
    // phase 已是 group-committing、svn 还没起：服务器上找不到 opid → 当作没提交
    let (fx, _, ca, _) = two_groups();
    let before = disk(&fx, F);
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Committing);
    assert_eq!(journal(&fx).unwrap().phase, Phase::GroupCommitting);
    assert!(matches!(
        resume_group_commit(&fx.wc_str()).unwrap(),
        GroupCommitOutcome::Rejected { .. }
    ));
    assert_eq!(disk(&fx, F), before);
    assert_eq!(server_head(&fx), server);
    assert!(journal(&fx).is_none());
}

#[test]
fn commit_whose_answer_was_lost_is_found_by_its_opid() {
    // 提交落地了、但 journal 里没来得及记 revision（停在 group-committing）：靠 revprop 找到它
    let (fx, _, ca, _) = two_groups();
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Committed);
    lose_the_answer(&fx, server);
    let rev = committed_rev(&resume_group_commit(&fx.wc_str()).unwrap());
    assert_eq!(rev, server + 1);
    assert_eq!(read_records(&fx.wc_str())[0].rev, rev);
    assert!(journal(&fx).is_none());
}

/// 把「提交后、写回前崩溃」改成「答复丢了」的真实形态：journal 里没有 revision、停在
/// group-committing；工作副本里 F 的 BASE 还是提交前的 revision（svn 没来得及做提交后的
/// 收尾），磁盘仍是 T（独立 review 第 11 条：原来 BASE 已经前进，测的不是这个形态）。
fn lose_the_answer(fx: &SvnFixture, old_rev: u64) {
    let mut j = journal(fx).unwrap();
    j.committed_rev = None;
    j.phase = Phase::GroupCommitting;
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    let t = std::fs::read(fx.wc().join(F)).unwrap();
    svn_out(&fx.wc(), &["update", "-q", "-r", &old_rev.to_string(), F]);
    std::fs::write(fx.wc().join(F), &t).unwrap();
    assert_eq!(svn_item(fx, F), "modified", "BASE 回到提交前，磁盘是 T");
}

#[test]
fn lost_answer_is_found_even_after_the_probe_path_was_removed_on_the_server() {
    // 独立 review 第 5 条：查证用的路径在服务器上被删了，对它 svn log 每次都 E160013，
    // 原来就永远「拿不准」，记录卡住更新、交付、跟进。改问工作副本根
    let (fx, _, ca, _) = two_groups();
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Committed);
    lose_the_answer(&fx, server);
    let url = format!("{}/{F}", file_url(&fx.repo()));
    svn_out(fx.path(), &["rm", "-q", "-m", "colleague removed it", &url]);
    let rev = committed_rev(&resume_group_commit(&fx.wc_str()).unwrap());
    assert_eq!(rev, server + 1);
    assert!(journal(&fx).is_none());
}

#[test]
fn file_saved_after_confirming_is_not_overwritten() {
    // 独立 review 第 4 条：G0 核对之后、写 T 之前，agent / IDE 存了文件。原来照样覆盖成 T，
    // 写回时写的是 G0 存下的旧字节，这次保存无声丢失
    let (fx, _, ca, _) = two_groups();
    let server = server_head(&fx);
    let p = preview(&fx, &[&ca]);
    let e = run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &|s: GroupStep, repo: &str| {
            if s == GroupStep::Journaled {
                std::fs::write(std::path::Path::new(repo).join(F), "saved by agent\n").unwrap();
            }
        },
    )
    .unwrap_err();
    assert_eq!(e.code, "svn_group_changed_on_disk", "{}", e.message);
    assert_eq!(disk(&fx, F), "saved by agent\n");
    assert_eq!(server_head(&fx), server);
    assert!(journal(&fx).is_none());
}

#[test]
fn failed_write_back_keeps_the_journal_and_resume_writes_it_again() {
    // 独立 review 第 3 条：写回失败（被占用、只读）时原来照样删 journal，磁盘停在只含这一组的
    // 版本上，「恢复」也没了。用占住临时文件名的目录让写回失败（容器里是 root，改权限挡不住）
    let (fx, base, ca, _) = two_groups();
    let before = disk(&fx, F);
    let server = server_head(&fx);
    let (dir, name) = F.rsplit_once('/').unwrap_or(("", F));
    let blocker = fx
        .wc()
        .join(dir)
        .join(format!(".{name}.mygitclient-{}.tmp", std::process::id()));
    let p = preview(&fx, &[&ca]);
    let blocker2 = blocker.clone();
    let o = run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &move |s: GroupStep, _: &str| {
            if s == GroupStep::Committed {
                std::fs::create_dir(&blocker2).unwrap();
            }
        },
    )
    .unwrap();
    match &o {
        GroupCommitOutcome::Committed { not_restored, .. } => {
            assert_eq!(not_restored.len(), 1, "{not_restored:?}");
            assert!(not_restored[0].retry, "{not_restored:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        disk(&fx, F),
        text(&edit(&base, &[(2, "A2"), (3, "A3")])),
        "磁盘还停在 T"
    );
    let j = journal(&fx).expect("journal 留着，「恢复」才能再写");
    assert_eq!(j.phase, Phase::GroupRestoring);
    assert_eq!(j.committed_rev, Some(server + 1));
    assert_eq!(
        read_records(&fx.wc_str()).len(),
        1,
        "提交确实发生了，记录照写"
    );

    std::fs::remove_dir(&blocker).unwrap();
    match resume_group_commit(&fx.wc_str()).unwrap() {
        GroupCommitOutcome::Committed {
            rev, not_restored, ..
        } => {
            assert_eq!(rev, server + 1);
            assert!(not_restored.is_empty(), "{not_restored:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), before);
    assert!(journal(&fx).is_none());
    assert_eq!(read_records(&fx.wc_str()).len(), 1);
    assert_eq!(server_head(&fx), server + 1, "恢复不会再提交一次");
}

#[test]
fn unknown_result_keeps_the_journal_until_the_server_answers() {
    // 提交时仓库不可达（E170013 之类）：拿不准，journal 留着；能连上之后「恢复」查证收尾
    let (fx, _, ca, _) = two_groups();
    let before = disk(&fx, F);
    let p = preview(&fx, &[&ca]);
    let away = fx.path().join("repo-away");
    let repo = fx.repo();
    let away2 = away.clone();
    let o = run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &move |s: GroupStep, _: &str| {
            if s == GroupStep::Committing {
                std::fs::rename(&repo, &away2).unwrap();
            }
        },
    )
    .unwrap();
    match &o {
        GroupCommitOutcome::Unknown {
            message,
            not_restored,
        } => {
            assert!(message.contains("mygitclient:opid="), "{message}");
            assert!(not_restored.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), before, "拿不准时磁盘也写回");
    let j = journal(&fx).expect("journal 保留");
    assert_eq!(j.phase, Phase::GroupRestoring);
    assert!(j.group.as_ref().unwrap().commit_unknown);

    // 仍连不上：还是拿不准
    assert!(matches!(
        resume_group_commit(&fx.wc_str()).unwrap(),
        GroupCommitOutcome::Unknown { .. }
    ));
    assert!(journal(&fx).is_some());

    std::fs::rename(&away, fx.repo()).unwrap();
    assert!(matches!(
        resume_group_commit(&fx.wc_str()).unwrap(),
        GroupCommitOutcome::Rejected { .. }
    ));
    assert!(journal(&fx).is_none());
    assert!(read_records(&fx.wc_str()).is_empty());
}

#[test]
fn no_svn_commit_when_the_group_has_no_changes() {
    // 设计 §10 用例 9：F 为空时拒绝，journal 都不建
    let (fx, base) = seeded();
    write(&fx, F, &text(&edit(&base, &[(2, "x")])));
    let c1 = commit_all(&fx, "[featureA] 改");
    write(&fx, F, &text(&base));
    let c2 = commit_all(&fx, "[featureA] 改回来");
    let p = preview(&fx, &[&c1, &c2]);
    assert_eq!(kinds(&p), vec!["noChanges"]);
    let server = server_head(&fx);
    let e = run_group_commit(&fx.wc_str(), &expect_from(&p, &[&c1, &c2], "m")).unwrap_err();
    assert_eq!(e.code, "svn_group_blocked", "{}", e.message);
    assert_eq!(server_head(&fx), server);
    assert!(journal(&fx).is_none());
}

#[test]
fn commit_targets_refuse_an_empty_list() {
    // 「空目标 = 整个工作副本」：目标只经 `commit_targets` 产生，它对空清单报错
    let e = app_lib::engine::svn_sync_out::commit_targets(&[], &[]).unwrap_err();
    assert_eq!(e.code, "sync_out_empty_targets");
}

#[test]
fn added_file_is_committed_with_its_new_parent() {
    // 设计 §10 用例 10
    let (fx, base) = seeded();
    write(&fx, "Code/Sub/New.cs", "new\n");
    let ca = commit_all(&fx, "[featureA] 新文件");
    write(&fx, F, &text(&edit(&base, &[(5, "B5")])));
    commit_all(&fx, "[featureB] b");
    let rev = committed_rev(&commit_group(&fx, &[&ca]));
    assert_eq!(server_cat(&fx, "Code/Sub/New.cs"), "new\n");
    let changed = changed_paths(&fx, rev);
    assert_eq!(changed.len(), 2, "{changed:?}");
    assert!(
        changed.iter().any(|p| p.ends_with("Code/Sub")),
        "{changed:?}"
    );
    assert_eq!(server_cat(&fx, F), text(&base), "B 没交上去");
    assert_eq!(svn_item(&fx, "Code/Sub/New.cs"), "normal");
}

#[test]
fn added_file_is_unscheduled_when_the_commit_is_rejected() {
    let (fx, _) = seeded();
    write(&fx, "Code/Sub/New.cs", "new\n");
    let ca = commit_all(&fx, "[featureA] 新文件");
    install_rejecting_pre_commit_hook(&fx);
    let p = preview(&fx, &[&ca]);
    assert!(matches!(
        run_group_commit(&fx.wc_str(), &expect_from(&p, &[&ca], "m")).unwrap(),
        GroupCommitOutcome::Rejected { .. }
    ));
    assert_eq!(svn_item(&fx, "Code/Sub"), "unversioned");
    assert_eq!(disk(&fx, "Code/Sub/New.cs"), "new\n");
    assert!(journal(&fx).is_none());
}

#[test]
fn expect_mismatch_refuses_before_touching_disk() {
    let (fx, _, ca, _) = two_groups();
    let p = preview(&fx, &[&ca]);
    let before = disk(&fx, F);

    let mut e = expect_from(&p, &[&ca], "m");
    e.target_tree = "0".repeat(40);
    let err = run_group_commit(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "svn_group_needs_reconfirm");

    // 确认之后又提交了一次
    write(&fx, "Code/Other.cs", "x\n");
    commit_all(&fx, "[featureB] other");
    let err = run_group_commit(&fx.wc_str(), &expect_from(&p, &[&ca], "m")).unwrap_err();
    assert_eq!(err.code, "svn_group_state_changed");

    assert_eq!(disk(&fx, F), before);
    assert!(journal(&fx).is_none());
}

#[test]
fn empty_message_is_refused() {
    let (fx, _, ca, _) = two_groups();
    let p = preview(&fx, &[&ca]);
    let err = run_group_commit(&fx.wc_str(), &expect_from(&p, &[&ca], "  ")).unwrap_err();
    assert_eq!(err.code, "svn_group_empty_message");
}

#[test]
fn resume_without_a_journal_is_an_error() {
    let (fx, _) = seeded();
    let e = resume_group_commit(&fx.wc_str()).unwrap_err();
    assert_eq!(e.code, "svn_group_nothing_to_resume");
}

/// 错误码；`Ok` 时是结果的 Debug 文本（跟进把有些拒绝放在 `Ok(Refused { code, .. })` 里）。
fn code_of<T: std::fmt::Debug>(r: app_lib::error::Result<T>) -> String {
    match r {
        Err(e) => e.code,
        Ok(v) => format!("{v:?}"),
    }
}

#[test]
fn other_flows_refuse_a_group_commit_journal() {
    // Task 4：更新、交付、跟进、手动跟进、基线移动的每个入口都认出按组提交的记录，指向「恢复」，
    // 不套用自己的继续 / 放弃，记录原样留着
    use app_lib::engine::svn_follow::{follow_auto, manual_follow, resume_follow};
    use app_lib::engine::svn_sync_check::preview_sync_in;
    use app_lib::engine::svn_sync_in::{abort_sync, continue_sync};
    use app_lib::engine::svn_sync_out::{abort_sync_out, continue_sync_out};
    use app_lib::engine::svn_sync_out_check::preview_sync_out;
    let (fx, _, ca, _) = two_groups();
    crash_at(&fx, &[&ca], GroupStep::Written);
    let before = journal(&fx).unwrap();
    let wc = fx.wc_str();
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
    let cases: Vec<(&str, String)> = vec![
        ("preview_sync_in", code_of(preview_sync_in(&wc))),
        ("continue_sync", code_of(continue_sync(&wc))),
        ("abort_sync", code_of(abort_sync(&wc))),
        ("preview_sync_out", code_of(preview_sync_out(&wc))),
        ("continue_sync_out", code_of(continue_sync_out(&wc))),
        ("abort_sync_out", code_of(abort_sync_out(&wc))),
        ("follow", code_of(follow(&wc, "f"))),
        ("follow_auto", code_of(follow_auto(&wc, "f"))),
        ("manual_follow", code_of(manual_follow(&wc, "f"))),
        ("resume_follow", code_of(resume_follow(&wc))),
        (
            "hold_for_baseline_move",
            code_of(app_lib::commands::svn::hold_for_baseline_move(&wc).map(|_| ())),
        ),
    ];
    for (name, got) in &cases {
        assert!(
            got.contains("svn_group_commit_unfinished"),
            "{name} 应当指向按组提交的「恢复」：{got}"
        );
    }
    assert_eq!(journal(&fx).unwrap(), before, "记录原样留着");
    // 恢复照常可用
    assert!(matches!(
        resume_group_commit(&wc).unwrap(),
        GroupCommitOutcome::Rejected { .. }
    ));
}

/// 前端 `src/engine/svnGroupCommit.ts` 照着这些 JSON 形状写类型（`kind` 标签、camelCase 字段）。
/// Tauri 不做编译期检查，改了 serde 属性只会在运行时让界面拿到 undefined。
#[test]
fn json_shapes_match_the_frontend_types() {
    use serde_json::json;
    let cand = GroupCandidate {
        oid: "a".into(),
        summary: "[featureA] x".into(),
        local_only: true,
        merge: false,
    };
    assert_eq!(
        serde_json::to_value(&cand).unwrap(),
        json!({ "oid": "a", "summary": "[featureA] x", "localOnly": true, "merge": false })
    );
    let blockers = [
        Blocker::TextConflict {
            commit: "c".into(),
            files: vec!["Code/main.lua".into()],
        },
        Blocker::NoChanges,
        Blocker::Unsupported { files: vec![] },
        Blocker::OutsideWhitelist { files: vec![] },
        Blocker::Dirty { files: vec![] },
        Blocker::BaselineBehind { files: vec![] },
        Blocker::Stale { files: vec![] },
        Blocker::EolRuleMissing,
    ];
    let kinds: Vec<_> = blockers
        .iter()
        .map(|b| serde_json::to_value(b).unwrap()["kind"].clone())
        .collect();
    assert_eq!(
        kinds,
        vec![
            json!("textConflict"),
            json!("noChanges"),
            json!("unsupported"),
            json!("outsideWhitelist"),
            json!("dirty"),
            json!("baselineBehind"),
            json!("stale"),
            json!("eolRuleMissing"),
        ]
    );
    assert_eq!(
        serde_json::to_value(&blockers[0]).unwrap(),
        json!({ "kind": "textConflict", "commit": "c", "files": ["Code/main.lua"] })
    );
    let preview = GroupCommitPreview {
        baseline_oid: "b".into(),
        head: "h".into(),
        branch: "work".into(),
        target_tree: None,
        files: vec![GroupFile {
            path: "Code/A.lua".into(),
            status: "A".into(),
            head_blob: "x".into(),
            target_blob: "y".into(),
        }],
        blockers: vec![],
        warnings: vec![],
        hints: vec![],
        unchecked: vec![],
        syntax_tool: "notNeeded".into(),
        syntax_checked: 0,
        luajit: None,
    };
    assert_eq!(
        serde_json::to_value(&preview).unwrap(),
        json!({
            "baselineOid": "b", "head": "h", "branch": "work", "targetTree": null,
            "files": [{ "path": "Code/A.lua", "status": "A", "headBlob": "x", "targetBlob": "y" }],
            "blockers": [], "warnings": [], "hints": [], "unchecked": [],
            "syntaxTool": "notNeeded", "syntaxChecked": 0, "luajit": null
        })
    );
    let outcome = GroupCommitOutcome::Committed {
        rev: 1251,
        files: vec!["Code/A.lua".into()],
        not_restored: vec![NotRestored {
            path: "Code/A.lua".into(),
            head_blob: "x".into(),
            reason: "r".into(),
            retry: true,
        }],
    };
    assert_eq!(
        serde_json::to_value(&outcome).unwrap(),
        json!({
            "kind": "committed", "rev": 1251, "files": ["Code/A.lua"],
            "notRestored": [{ "path": "Code/A.lua", "headBlob": "x", "reason": "r", "retry": true }]
        })
    );
    for (o, kind) in [
        (
            GroupCommitOutcome::Rejected {
                message: "m".into(),
                not_restored: vec![],
            },
            "rejected",
        ),
        (
            GroupCommitOutcome::Unknown {
                message: "m".into(),
                not_restored: vec![],
            },
            "unknown",
        ),
    ] {
        assert_eq!(
            serde_json::to_value(&o).unwrap(),
            json!({ "kind": kind, "message": "m", "notRestored": [] })
        );
    }
    // 前端 `expectFromPreview` 发来的形状
    let e: GroupCommitExpect = serde_json::from_value(json!({
        "commits": ["c1"], "head": "h", "baselineOid": "b", "targetTree": "t",
        "files": ["Code/A.lua"], "message": "[featureA] x"
    }))
    .unwrap();
    assert_eq!(e.baseline_oid, "b");
    assert_eq!(e.target_tree, "t");
}

// —— 独立 review 第二轮 ——

/// 在工作副本根上留一把 svn 写锁，形态与「svn commit 还在后台跑 / 崩了没解锁」相同
/// （`svn status` 显示 `L`）。直接写 wc.db 的 `WC_LOCK` 表：各平台都能造，不靠独占文件。
fn lock_wc(fx: &SvnFixture) {
    let db = rusqlite::Connection::open(fx.wc().join(".svn/wc.db")).unwrap();
    db.execute(
        "INSERT INTO WC_LOCK (wc_id, local_dir_relpath, locked_levels) VALUES (1, '', -1)",
        [],
    )
    .unwrap();
    let st = svn_out(&fx.wc(), &["status", "--xml", "--depth=empty", "."]);
    assert!(
        st.contains("wc-locked=\"true\""),
        "前提：svn 认出写锁：{st}"
    );
}
fn unlock_wc(fx: &SvnFixture) {
    let db = rusqlite::Connection::open(fx.wc().join(".svn/wc.db")).unwrap();
    db.execute("DELETE FROM WC_LOCK", []).unwrap();
}

#[test]
fn resume_leaves_disk_alone_while_locked_even_when_the_server_has_the_commit() {
    // 第二轮第 1 条：查到了提交，但上一次的 svn commit 还锁着工作副本——不写回、记下 revision
    let (fx, base, ca, _) = two_groups();
    let before = disk(&fx, F);
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Committed);
    lose_the_answer(&fx, server);
    let t = text(&edit(&base, &[(2, "A2"), (3, "A3")]));
    lock_wc(&fx);

    match resume_group_commit(&fx.wc_str()).unwrap() {
        GroupCommitOutcome::Waiting { rev, not_restored } => {
            assert_eq!(rev, Some(server + 1));
            assert!(not_restored.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), t, "锁着时磁盘不动");
    let j = journal(&fx).expect("journal 留着");
    assert_eq!(j.committed_rev, Some(server + 1), "查到的 revision 记下来");
    assert!(read_records(&fx.wc_str()).is_empty());

    unlock_wc(&fx);
    assert_eq!(
        committed_rev(&resume_group_commit(&fx.wc_str()).unwrap()),
        server + 1
    );
    assert_eq!(disk(&fx, F), before);
    assert!(journal(&fx).is_none());
}

#[test]
fn resume_leaves_disk_alone_while_locked_when_the_server_cannot_be_asked() {
    // 第二轮第 1 条：连不上服务器（原来直接写回），工作副本又锁着
    let (fx, base, ca, _) = two_groups();
    let before = disk(&fx, F);
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Committed);
    lose_the_answer(&fx, server);
    let t = text(&edit(&base, &[(2, "A2"), (3, "A3")]));
    let away = fx.path().join("repo-away");
    std::fs::rename(fx.repo(), &away).unwrap();
    lock_wc(&fx);

    match resume_group_commit(&fx.wc_str()).unwrap() {
        GroupCommitOutcome::Waiting { rev, .. } => assert_eq!(rev, None),
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), t, "锁着时磁盘不动");
    let j = journal(&fx).expect("journal 留着");
    assert!(j.group.as_ref().unwrap().commit_unknown);

    unlock_wc(&fx);
    std::fs::rename(&away, fx.repo()).unwrap();
    assert_eq!(
        committed_rev(&resume_group_commit(&fx.wc_str()).unwrap()),
        server + 1
    );
    assert_eq!(disk(&fx, F), before);
    assert!(journal(&fx).is_none());
}

#[test]
fn resume_leaves_disk_alone_while_locked_when_the_server_has_nothing() {
    // 原有的那一条（查不到 + 锁着）改成同一个结局
    let (fx, base, ca, _) = two_groups();
    let server = server_head(&fx);
    crash_at(&fx, &[&ca], GroupStep::Committing);
    lock_wc(&fx);
    match resume_group_commit(&fx.wc_str()).unwrap() {
        GroupCommitOutcome::Waiting { rev, .. } => assert_eq!(rev, None),
        other => panic!("{other:?}"),
    }
    assert_eq!(disk(&fx, F), text(&edit(&base, &[(2, "A2"), (3, "A3")])));
    assert_eq!(server_head(&fx), server);
    assert!(journal(&fx).is_some());
}

#[test]
fn added_file_matched_by_svn_ignore_is_not_baseline_behind_and_commits() {
    // 第二轮第 2 条：父目录的 svn:ignore 命中新文件，`svn status` 报 `ignored`。原来算「基线落后」，
    // 「先跟进」永远消不掉
    let (fx, _) = seeded();
    svn_out(&fx.wc(), &["propset", "-q", "svn:ignore", "New.cs", "Code"]);
    write(&fx, "Code/New.cs", "new\n");
    let c = commit_all(&fx, "[featureA] 新文件");
    assert_eq!(svn_item(&fx, "Code/New.cs"), "ignored", "前提");
    let p = preview(&fx, &[&c]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    committed_rev(&commit_group(&fx, &[&c]));
    assert_eq!(server_cat(&fx, "Code/New.cs"), "new\n");
}

fn raw_pins(fx: &SvnFixture) -> String {
    git(
        fx,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/mygitclient/group/",
        ],
    )
}

#[test]
fn raw_bytes_survive_gc_while_the_journal_is_kept() {
    // 第二轮第 3 条：写回用的原始字节原来是没有 ref 指着的散对象，`gc --prune=now` 之后
    // 「恢复」永远写不回去。只有检出过滤器改字节时它才与 HEAD 的 blob 不同（否则同一个对象、
    // 分支上本来就可达，钉不钉都一样）：这里给 F 配 `eol=crlf`，磁盘是 CRLF、blob 是 LF
    let (fx, _, ca, _) = two_groups();
    let attrs = fx.wc().join(".git/info/attributes");
    let mut a = std::fs::read_to_string(&attrs).unwrap();
    a.push_str("*.cs text eol=crlf\n");
    std::fs::write(&attrs, a).unwrap();
    let crlf = disk(&fx, F).replace('\n', "\r\n");
    write(&fx, F, &crlf);
    // 改了属性之后索引的 stat 信息过期，status 会报 M；add 一次刷新，内容不变
    git(&fx, &["add", "--", F]);
    assert_eq!(
        git(&fx, &["status", "--porcelain"]),
        "",
        "前提：git 看不出改动"
    );
    let before = std::fs::read(fx.wc().join(F)).unwrap();
    let server = server_head(&fx);
    let (dir, name) = F.rsplit_once('/').unwrap();
    let blocker = fx
        .wc()
        .join(dir)
        .join(format!(".{name}.mygitclient-{}.tmp", std::process::id()));
    let p = preview(&fx, &[&ca]);
    let blocker2 = blocker.clone();
    let o = run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &move |s: GroupStep, _: &str| {
            if s == GroupStep::Committed {
                std::fs::create_dir(&blocker2).unwrap();
            }
        },
    )
    .unwrap();
    assert_eq!(committed_rev(&o), server + 1);
    assert_ne!(
        std::fs::read(fx.wc().join(F)).unwrap(),
        before,
        "磁盘停在 T"
    );
    assert!(!raw_pins(&fx).is_empty(), "journal 在，原始字节钉着");

    git(&fx, &["reflog", "expire", "--expire=now", "--all"]);
    git(&fx, &["gc", "-q", "--prune=now"]);
    std::fs::remove_dir(&blocker).unwrap();
    match resume_group_commit(&fx.wc_str()).unwrap() {
        GroupCommitOutcome::Committed { not_restored, .. } => {
            assert!(not_restored.is_empty(), "{not_restored:?}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        std::fs::read(fx.wc().join(F)).unwrap(),
        before,
        "按字节写回"
    );
    assert!(journal(&fx).is_none());
    assert_eq!(raw_pins(&fx), "", "收尾之后拆掉");
}

#[test]
fn raw_pin_is_removed_on_every_ending() {
    // 成功、被拒、写前就停下：journal 删掉的同时 ref 也拆掉，不留垃圾
    let (fx, _, ca, _) = two_groups();
    committed_rev(&commit_group(&fx, &[&ca]));
    assert_eq!(raw_pins(&fx), "");

    let (fx, _, ca, _) = two_groups();
    install_rejecting_pre_commit_hook(&fx);
    let p = preview(&fx, &[&ca]);
    assert!(matches!(
        run_group_commit(&fx.wc_str(), &expect_from(&p, &[&ca], "m")).unwrap(),
        GroupCommitOutcome::Rejected { .. }
    ));
    assert_eq!(raw_pins(&fx), "");

    let (fx, _, ca, _) = two_groups();
    let p = preview(&fx, &[&ca]);
    run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &|s: GroupStep, repo: &str| {
            if s == GroupStep::Journaled {
                std::fs::write(std::path::Path::new(repo).join(F), "saved by agent\n").unwrap();
            }
        },
    )
    .unwrap_err();
    assert_eq!(raw_pins(&fx), "");
}

#[test]
fn git_writes_are_refused_while_a_file_is_left_at_the_group_version() {
    // 第二轮第 4 条：写回失败、磁盘停在 T 上时，jkk 里暂存 / 提交会把别的组的改动从分支上撤掉
    use app_lib::vcs::svn::SvnGitBackend;
    use app_lib::vcs::Vcs;
    let (fx, _, ca, _) = two_groups();
    let (dir, name) = F.rsplit_once('/').unwrap();
    let blocker = fx
        .wc()
        .join(dir)
        .join(format!(".{name}.mygitclient-{}.tmp", std::process::id()));
    let p = preview(&fx, &[&ca]);
    let blocker2 = blocker.clone();
    run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &move |s: GroupStep, _: &str| {
            if s == GroupStep::Committed {
                std::fs::create_dir(&blocker2).unwrap();
            }
        },
    )
    .unwrap();
    let head_before = head(&fx);
    let vcs = SvnGitBackend::open(&fx.wc_str()).unwrap();
    let e = vcs.stage(&[F.to_string()]).unwrap_err();
    assert_eq!(e.code, "svn_group_commit_unfinished", "{}", e.message);
    assert_eq!(
        vcs.commit("x", false).unwrap_err().code,
        "svn_group_commit_unfinished"
    );
    assert_eq!(
        vcs.stash_push(None, false).unwrap_err().code,
        "svn_group_commit_unfinished"
    );
    assert_eq!(head(&fx), head_before);
    assert_eq!(git(&fx, &["diff", "--cached", "--name-only"]), "");

    // 写回之后放行
    std::fs::remove_dir(&blocker).unwrap();
    resume_group_commit(&fx.wc_str()).unwrap();
    vcs.stage(&[F.to_string()]).unwrap();
}

#[test]
fn git_writes_are_allowed_once_the_disk_is_restored_even_if_the_result_is_unknown() {
    // 拿不准、但磁盘已写回：断网几小时也要能照常提交
    use app_lib::vcs::svn::SvnGitBackend;
    use app_lib::vcs::Vcs;
    let (fx, _, ca, _) = two_groups();
    let p = preview(&fx, &[&ca]);
    let away = fx.path().join("repo-away");
    let repo = fx.repo();
    let away2 = away.clone();
    let o = run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, &[&ca], "m"),
        &move |s: GroupStep, _: &str| {
            if s == GroupStep::Committing {
                std::fs::rename(&repo, &away2).unwrap();
            }
        },
    )
    .unwrap();
    assert!(matches!(o, GroupCommitOutcome::Unknown { .. }));
    assert!(journal(&fx).is_some());
    write(&fx, "Code/Other.cs", "x\n");
    let vcs = SvnGitBackend::open(&fx.wc_str()).unwrap();
    vcs.stage(&["Code/Other.cs".to_string()]).unwrap();
    std::fs::rename(&away, fx.repo()).unwrap();
}

/// 写回失败、F 在磁盘上停在 T 的现场。返回挡住写回的目录，删掉它「恢复」才能成功。
fn leave_at_target(fx: &SvnFixture, sel: &[&str]) -> std::path::PathBuf {
    let (dir, name) = F.rsplit_once('/').unwrap();
    let blocker = fx
        .wc()
        .join(dir)
        .join(format!(".{name}.mygitclient-{}.tmp", std::process::id()));
    let p = preview(fx, sel);
    let blocker2 = blocker.clone();
    run_group_commit_probed(
        &fx.wc_str(),
        &expect_from(&p, sel, "m"),
        &move |s: GroupStep, _: &str| {
            if s == GroupStep::Committed {
                std::fs::create_dir(&blocker2).unwrap();
            }
        },
    )
    .unwrap();
    blocker
}

#[test]
fn revert_is_refused_while_a_file_is_left_at_the_group_version() {
    // revert 不走 `trait Vcs`，七个写方法上的守卫拦不到它
    use app_lib::engine::commit_ops::revert;
    let (fx, _, ca, cb) = two_groups();
    write(&fx, "Code/Other.cs", "x\n");
    let other = commit_all(&fx, "[featureB] other");
    let blocker = leave_at_target(&fx, &[&ca]);
    let (head_before, disk_before) = (head(&fx), disk(&fx, F));
    // 撤销的提交碰没碰停在 T 上的文件，都要拒绝
    let got: Vec<String> = [&other, &cb]
        .iter()
        .map(|rev| code_of(revert(&fx.wc_str(), rev)))
        .collect();
    assert_eq!(
        got,
        ["svn_group_commit_unfinished", "svn_group_commit_unfinished"]
    );
    assert_eq!(head(&fx), head_before);
    assert_eq!(disk(&fx, F), disk_before);
    assert!(fx.wc().join("Code/Other.cs").exists());

    // 写回之后放行
    std::fs::remove_dir(&blocker).unwrap();
    resume_group_commit(&fx.wc_str()).unwrap();
    revert(&fx.wc_str(), &other).unwrap();
    assert!(!fx.wc().join("Code/Other.cs").exists());
}
