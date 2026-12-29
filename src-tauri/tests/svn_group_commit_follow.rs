#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 跟进读按组提交记录（计划 `2026-12-17-svn-group-commit-pr1.md` Task 3b）。
//!
//! fixture 同 `svn_group_commit.rs`：wc1 是「你」（混合仓库，白名单 `Code/`），`Code/A.cs` 30 行作基线。
//! 提交一律走 `run_group_commit`，它写按组提交记录、不写 TortoiseSVN 事件。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_config::{read_config, write_config};
use app_lib::engine::svn_follow::fault;
use app_lib::engine::svn_follow::{follow, FollowOutcome};
use app_lib::engine::svn_follow_mark::write_mark;
use app_lib::engine::svn_group_commit::{
    preview_group_commit, run_group_commit, run_group_commit_probed, GroupCommitExpect,
    GroupCommitOutcome, GroupStep,
};
use app_lib::engine::svn_group_record::{read_records, write_record, GroupRecord, RECORD_VERSION};
use app_lib::engine::tsvn_hooks::HookHealth;
use app_lib::engine::tsvn_inbox::{write_event, TsvnEvent};
use std::process::Command;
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
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
fn healthy() -> fault::Armed {
    fault::pretend_hook_health(HookHealth::Healthy { block_leaks: true })
}
fn unhooked() -> fault::Armed {
    fault::pretend_hook_health(HookHealth::NotRegistered)
}
fn event(fx: &SvnFixture, kind: &str, paths: &[&str], revision: Option<u64>) {
    write_event(
        &fx.wc_str(),
        &TsvnEvent {
            version: 1,
            kind: kind.to_string(),
            at_ms: now_ms(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            revision,
            error: None,
            warned: None,
            cleared: None,
        },
    )
    .unwrap();
}
/// file:// 下提交者就是系统用户：把「我」设成它。没有钩子时跟进按作者认「是不是我交的」。
fn i_am_the_committer(fx: &SvnFixture) {
    let out = Command::new("svn")
        .current_dir(fx.wc())
        .args(["info", "--show-item", "last-changed-author", "--", F])
        .output()
        .unwrap();
    let mut cfg = read_config(&fx.wc_str()).unwrap();
    cfg.svn_user = Some(String::from_utf8_lossy(&out.stdout).trim().to_string());
    write_config(&fx.wc_str(), &cfg).unwrap();
}

fn seeded() -> (SvnFixture, Vec<String>) {
    let fx = hybrid_with_colleague();
    let base = lines(30);
    write(&fx, F, &text(&base));
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "seed", "--non-interactive", "--", F],
    );
    let _h = unhooked();
    match follow(&fx.wc_str(), "seed").unwrap() {
        FollowOutcome::Done { .. } => {}
        other => panic!("seed 跟进应当 Done：{other:?}"),
    }
    (fx, base)
}

/// S1（第 1 行）→ U1（第 `u` 行）→ S2（第 `s2` 行）。返回 (fx, s1, s2, 提交前 HEAD 的树)。
fn s1_u1_s2(u: usize, s2: usize) -> (SvnFixture, String, String, String) {
    let (fx, base) = seeded();
    let v1 = edit(&base, &[(1, "S1")]);
    write(&fx, F, &text(&v1));
    let c1 = commit_all(&fx, "[featureA] s1");
    let v2 = edit(&v1, &[(u, "U1")]);
    write(&fx, F, &text(&v2));
    commit_all(&fx, "[featureB] u1");
    write(&fx, F, &text(&edit(&v2, &[(s2, "S2")])));
    let c2 = commit_all(&fx, "[featureA] s2");
    let tree = tree(&fx, "HEAD");
    (fx, c1, c2, tree)
}

fn expect(fx: &SvnFixture, sel: &[&str]) -> GroupCommitExpect {
    let sel: Vec<String> = sel.iter().map(|s| s.to_string()).collect();
    let p = preview_group_commit(&fx.wc_str(), &sel).unwrap();
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    GroupCommitExpect {
        commits: sel,
        head: p.head.clone(),
        baseline_oid: p.baseline_oid.clone(),
        target_tree: p.target_tree.clone().unwrap(),
        files: p.files.iter().map(|f| f.path.clone()).collect(),
        message: "featureA".into(),
        acknowledged: Vec::new(),
    }
}
fn committed(o: GroupCommitOutcome) -> u64 {
    match o {
        GroupCommitOutcome::Committed { rev, .. } => rev,
        other => panic!("应当已提交：{other:?}"),
    }
}
fn commit_group(fx: &SvnFixture, sel: &[&str]) -> u64 {
    committed(run_group_commit(&fx.wc_str(), &expect(fx, sel)).unwrap())
}
/// 最坏的情形：提交前后也有一份失焦快照和一对 TortoiseSVN 式的 Pre / Post 事件（用户别处的钩子、
/// 或者老版本写的）。Task 0 实测这时跟进会把 U 一起换掉；记录必须压过它们。
fn commit_group_with_events(fx: &SvnFixture, sel: &[&str]) -> u64 {
    let e = expect(fx, sel);
    let rev = committed(
        run_group_commit_probed(&fx.wc_str(), &e, &|s: GroupStep, repo: &str| {
            if s == GroupStep::Committing {
                write_mark(repo).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(5));
                event_at(repo, "pre_commit", None);
            }
        })
        .unwrap(),
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    event(fx, "post_commit", &[F], Some(rev));
    rev
}
fn event_at(repo: &str, kind: &str, revision: Option<u64>) {
    write_event(
        repo,
        &TsvnEvent {
            version: 1,
            kind: kind.to_string(),
            at_ms: now_ms(),
            paths: vec![F.to_string()],
            revision,
            error: None,
            warned: None,
            cleared: None,
        },
    )
    .unwrap();
}
fn tree(fx: &SvnFixture, rev: &str) -> String {
    git(fx, &["rev-parse", &format!("{rev}^{{tree}}")])
}
fn branch_subjects(fx: &SvnFixture) -> Vec<String> {
    let out = git(fx, &["log", "--reverse", "--format=%s", "svn/base..HEAD"]);
    out.lines().map(str::to_string).collect()
}
fn run_follow(fx: &SvnFixture) -> FollowOutcome {
    follow(&fx.wc_str(), "f").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}
/// 没有丢改动：要么 `Done` 且分支只剩 U1、末端树 == 提交前；要么停在冲突上、分支一动没动。
fn assert_u1_kept(fx: &SvnFixture, out: &FollowOutcome, head_before: &str, tree_before: &str) {
    match out {
        FollowOutcome::Done { .. } => {
            assert_eq!(branch_subjects(fx), vec!["[featureB] u1".to_string()]);
            assert_eq!(tree(fx, "HEAD"), tree_before);
        }
        FollowOutcome::NeedsManual { files, .. } => {
            assert_eq!(files, &vec![F.to_string()]);
            assert_eq!(git(fx, &["rev-parse", "work"]), head_before, "分支不能动");
        }
        other => panic!("{other:?}"),
    }
}

// —— 相邻：U1 与 S2 改相邻行（Task 0 Step 2 丢改动的形状）——
//
// jkk 自己提交不出这种形状：预检的 L0 把 S2 单独放到基线上就冲突（`svn_group_commit.rs` 的
// `target_conflict_when_s_and_u_touch_adjacent_lines`）。这里绕过 L0 手工提交、手写一条记录，钉住的是
// 跟进那一侧的兜底：L0 用 merge-tree、跟进核对用 merge-file，两边划冲突块的算法不保证一致。
// 同样的形状、同样的钩子事件，没有记录时 Task 0 实测跟进 `Done` 并把 U1 丢了。

/// 手工按组提交 S1 + S2（磁盘写成 T、svn commit、写回），再写一条按组提交记录。`events`：同时写失焦
/// 快照与一对 Pre / Post（Task 0 丢改动时的线索）。
fn adjacent_by_hand(events: bool) -> (SvnFixture, String, String) {
    let (fx, base) = seeded();
    let (u, s2) = (10, 11);
    let v1 = edit(&base, &[(1, "S1")]);
    write(&fx, F, &text(&v1));
    let c1 = commit_all(&fx, "[featureA] s1");
    let v2 = edit(&v1, &[(u, "U1")]);
    write(&fx, F, &text(&v2));
    commit_all(&fx, "[featureB] u1");
    let full = text(&edit(&v2, &[(s2, "S2")]));
    write(&fx, F, &full);
    let c2 = commit_all(&fx, "[featureA] s2");
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let tree_before = tree(&fx, "HEAD");

    write(&fx, F, &text(&edit(&base, &[(1, "S1"), (s2, "S2")])));
    if events {
        write_mark(&fx.wc_str()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        event(&fx, "pre_commit", &[F], None);
    }
    svn_cmd(
        &fx.wc(),
        &[
            "commit",
            "--depth=empty",
            "-m",
            "s",
            "--non-interactive",
            "--",
            F,
        ],
    );
    let rev: u64 = String::from_utf8_lossy(
        &Command::new("svn")
            .current_dir(fx.wc())
            .args(["info", "--show-item", "revision", "--", F])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .parse()
    .unwrap();
    if events {
        std::thread::sleep(std::time::Duration::from_millis(5));
        event(&fx, "post_commit", &[F], Some(rev));
    }
    write(&fx, F, &full);
    write_record(
        &fx.wc_str(),
        &GroupRecord {
            version: RECORD_VERSION,
            opid: "abc123".into(),
            rev,
            at_ms: now_ms(),
            head: head.clone(),
            paths: vec![F.to_string()],
            commits: vec![c1, c2],
        },
    )
    .unwrap();
    (fx, head, tree_before)
}

#[test]
fn adjacent_with_hooks_and_events_never_drops_u1() {
    let (fx, head_before, tree_before) = adjacent_by_hand(true);
    let _h = healthy();
    let out = run_follow(&fx);
    // U1 重放到「基线 + S1 + S2」上与 S2 相邻，冲突是真的：停在冲突框，分支不动
    assert!(matches!(out, FollowOutcome::NeedsManual { .. }), "{out:?}");
    assert_u1_kept(&fx, &out, &head_before, &tree_before);
    assert_eq!(read_records(&fx.wc_str()).len(), 1, "没跟进完，记录留着");
}

#[test]
fn adjacent_without_hooks_never_drops_u1() {
    let (fx, head_before, tree_before) = adjacent_by_hand(false);
    i_am_the_committer(&fx);
    let _h = unhooked();
    let out = run_follow(&fx);
    assert!(matches!(out, FollowOutcome::NeedsManual { .. }), "{out:?}");
    assert_u1_kept(&fx, &out, &head_before, &tree_before);
}

// —— 相隔较远：跟进完成，分支只剩 U1 ——

#[test]
fn far_apart_with_hooks_and_events_is_done() {
    let (fx, c1, c2, tree_before) = s1_u1_s2(15, 28);
    let head_before = git(&fx, &["rev-parse", "HEAD"]);
    commit_group_with_events(&fx, &[&c1, &c2]);
    let _h = healthy();
    let out = run_follow(&fx);
    assert!(matches!(out, FollowOutcome::Done { .. }), "{out:?}");
    assert_u1_kept(&fx, &out, &head_before, &tree_before);
    assert!(read_records(&fx.wc_str()).is_empty(), "S 都没了，记录清掉");
}

#[test]
fn far_apart_with_hooks_without_events_is_done() {
    let (fx, c1, c2, tree_before) = s1_u1_s2(15, 28);
    let head_before = git(&fx, &["rev-parse", "HEAD"]);
    commit_group(&fx, &[&c1, &c2]);
    let _h = healthy();
    let out = run_follow(&fx);
    assert!(matches!(out, FollowOutcome::Done { .. }), "{out:?}");
    assert_u1_kept(&fx, &out, &head_before, &tree_before);
}

#[test]
fn far_apart_without_hooks_is_done() {
    let (fx, c1, c2, tree_before) = s1_u1_s2(15, 28);
    let head_before = git(&fx, &["rev-parse", "HEAD"]);
    commit_group(&fx, &[&c1, &c2]);
    i_am_the_committer(&fx);
    let _h = unhooked();
    let out = run_follow(&fx);
    assert!(matches!(out, FollowOutcome::Done { .. }), "{out:?}");
    assert_u1_kept(&fx, &out, &head_before, &tree_before);
}

// —— 报告不提醒「故意没交的那一组」 ——

/// 报告里「没换成 SVN 版本的路径」（请确认）列出的提交说明。
fn not_rewritten(out: &FollowOutcome) -> Vec<String> {
    let FollowOutcome::Done { report, .. } = out else {
        panic!("{out:?}");
    };
    report
        .not_rewritten
        .iter()
        .map(|(oid, _)| report.commit_subjects[oid].clone())
        .collect()
}

#[test]
fn the_group_left_behind_is_not_flagged() {
    // U1 没交是用户自己选的，S2 的内容已经在 SVN 上：两个都没有要用户确认的
    for (hooks, events) in [(false, false), (true, false), (true, true)] {
        let (fx, c1, c2, tree_before) = s1_u1_s2(15, 28);
        let head_before = git(&fx, &["rev-parse", "HEAD"]);
        if events {
            commit_group_with_events(&fx, &[&c1, &c2]);
        } else {
            commit_group(&fx, &[&c1, &c2]);
        }
        i_am_the_committer(&fx);
        let _h = if hooks { healthy() } else { unhooked() };
        let out = run_follow(&fx);
        assert_eq!(
            not_rewritten(&out),
            Vec::<String>::new(),
            "钩子 {hooks} 事件 {events}"
        );
        assert_u1_kept(&fx, &out, &head_before, &tree_before);
    }
}

#[test]
fn a_later_partial_commit_of_the_group_left_behind_is_still_flagged() {
    // 按组提交之后，又用 TortoiseSVN 交了 U 的一部分：剩下的那部分是不是漏交，要用户确认
    let (fx, base) = seeded();
    let s = edit(&base, &[(1, "S1")]);
    write(&fx, F, &text(&s));
    let c = commit_all(&fx, "[featureA] s");
    let both = edit(&s, &[(10, "U1"), (20, "U2")]);
    write(&fx, F, &text(&both));
    commit_all(&fx, "[featureB] u");
    commit_group(&fx, &[&c]);
    write(&fx, F, &text(&edit(&s, &[(10, "U1")])));
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "part", "--non-interactive", "--", F],
    );
    write(&fx, F, &text(&both));
    i_am_the_committer(&fx);
    let _h = unhooked();
    let out = run_follow(&fx);
    assert_eq!(not_rewritten(&out), vec!["[featureB] u".to_string()]);
}

#[test]
fn a_selected_commit_that_stays_on_the_branch_is_still_flagged() {
    // S1 带着一行 debug，S2 又删掉它：交上去的版本里没有这一行，S1 核对不通过、照常重放。选中的提交
    // 留在了分支上，要用户确认；没选的 U1 不列
    let (fx, base) = seeded();
    let mut v1 = edit(&base, &[(1, "S1")]);
    v1.insert(2, "debug".to_string());
    write(&fx, F, &text(&v1));
    let c1 = commit_all(&fx, "[featureA] s1");
    let v2 = edit(&v1, &[(15, "U1")]);
    write(&fx, F, &text(&v2));
    commit_all(&fx, "[featureB] u1");
    let mut v3 = edit(&v2, &[(28, "S2")]);
    v3.remove(2);
    write(&fx, F, &text(&v3));
    let c2 = commit_all(&fx, "[featureA] s2");
    commit_group(&fx, &[&c1, &c2]);
    let _h = unhooked();
    let out = run_follow(&fx);
    assert_eq!(
        not_rewritten(&out),
        vec!["[featureA] s1".to_string(), "[featureA] s2".to_string()]
    );
}

#[test]
fn nothing_is_flagged_once_the_rest_is_committed_too() {
    // 按组交了 S，再用 TortoiseSVN 把剩下的 U1 整个交掉：分支上什么都不剩，没有要确认的
    let (fx, c1, c2, _) = s1_u1_s2(15, 28);
    commit_group(&fx, &[&c1, &c2]);
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "rest", "--non-interactive", "--", F],
    );
    i_am_the_committer(&fx);
    let _h = unhooked();
    let out = run_follow(&fx);
    assert_eq!(branch_subjects(&fx), Vec::<String>::new());
    assert_eq!(not_rewritten(&out), Vec::<String>::new());
}

// —— 记录与分支对不上 ——

#[test]
fn rewritten_s_is_replayed_not_superseded_and_nothing_is_lost() {
    // 提交之后分支被改写（S 的 OID 都变了）：记录里的 S 不在分支上，这一路不认，照常重放
    let (fx, c1, c2, tree_before) = s1_u1_s2(15, 28);
    commit_group(&fx, &[&c1, &c2]);
    git(&fx, &["rebase", "-q", "--force-rebase", "svn/base"]);
    assert_eq!(tree(&fx, "HEAD"), tree_before);
    let _h = unhooked();
    let out = run_follow(&fx);
    assert!(matches!(out, FollowOutcome::Done { .. }), "{out:?}");
    assert_eq!(tree(&fx, "HEAD"), tree_before, "末端树不变");
    assert!(
        branch_subjects(&fx).contains(&"[featureB] u1".to_string()),
        "{:?}",
        branch_subjects(&fx)
    );
    assert!(
        read_records(&fx.wc_str()).is_empty(),
        "S 不在任何分支上，记录清掉"
    );
}

#[test]
fn record_is_kept_while_another_branch_still_holds_s() {
    // `keep` 检出在另一个 worktree 里：跟进不移动它（「跟进期间这条分支被检出了」），它还含着 S，
    // 下次跟进它时还要用这条记录
    let (fx, c1, c2, tree_before) = s1_u1_s2(15, 28);
    git(&fx, &["branch", "keep", "HEAD"]);
    let wt = fx.path().join("wt-keep");
    git(
        &fx,
        &["worktree", "add", "-q", &wt.to_string_lossy(), "keep"],
    );
    commit_group(&fx, &[&c1, &c2]);
    let _h = unhooked();
    let out = run_follow(&fx);
    assert!(matches!(out, FollowOutcome::Done { .. }), "{out:?}");
    assert_eq!(tree(&fx, "HEAD"), tree_before);
    assert!(
        !git(&fx, &["branch", "--contains", &c1]).is_empty(),
        "keep 还含着 S1"
    );
    assert_eq!(
        read_records(&fx.wc_str()).len(),
        1,
        "还有分支含着 S，记录留着"
    );
}

#[test]
fn records_older_than_the_ttl_are_pruned_and_unreadable_ones_are_skipped() {
    use app_lib::engine::svn_group_record::{prune_records, RECORD_TTL_MS};
    let (fx, _) = seeded();
    let rec = |opid: &str, at_ms: i64| GroupRecord {
        version: RECORD_VERSION,
        opid: opid.into(),
        rev: 2,
        at_ms,
        head: "0".repeat(40),
        paths: vec![F.to_string()],
        commits: vec!["1".repeat(40)],
    };
    let now = now_ms();
    write_record(&fx.wc_str(), &rec("old", now - RECORD_TTL_MS - 1)).unwrap();
    write_record(&fx.wc_str(), &rec("fresh", now)).unwrap();
    let dir = fx.wc().join(".git/mygitclient/group-commits");
    std::fs::write(dir.join("broken.json"), "{").unwrap();
    assert_eq!(read_records(&fx.wc_str()).len(), 2);
    prune_records(&fx.wc_str(), &|_| false, now);
    let left: Vec<String> = read_records(&fx.wc_str())
        .into_iter()
        .map(|r| r.opid)
        .collect();
    assert_eq!(left, vec!["fresh".to_string()]);
}
