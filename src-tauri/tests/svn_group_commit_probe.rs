#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 按组提交（设计 2026-12-17-svn-group-commit-design.md）开工前实测（计划 PR1 Task 0）。
//!
//! 这里**不调**按组提交的产品代码，用 svn 命令手工走一遍「磁盘写成只含一组 → svn commit 这几个文件
//! → 写回完整内容 → 跟进」，钉住跟进在这种形状下的真实行为。结论记在
//! `docs/superpowers/plans/2026-12-17-svn-group-commit-pr1-decisions.md` 的 Task 0 一节。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_config::{read_config, write_config};
use app_lib::engine::svn_follow::fault;
use app_lib::engine::svn_follow::{follow, FollowOutcome, FollowReport};
use app_lib::engine::svn_follow_mark::write_mark;
use app_lib::engine::tsvn_hooks::HookHealth;
use app_lib::engine::tsvn_inbox::{write_event, TsvnEvent};
use std::process::Command;
use svn_fixtures::{hybrid_with_colleague, svn_cmd, SvnFixture};

const F: &str = "Code/A.cs";

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args).unwrap().trim().to_string()
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    std::fs::write(fx.wc().join(rel), s).unwrap();
}
fn read(fx: &SvnFixture, rel: &str) -> String {
    std::fs::read_to_string(fx.wc().join(rel)).unwrap()
}
fn commit_all(fx: &SvnFixture, msg: &str) -> String {
    git(fx, &["add", "-A"]);
    git(fx, &["commit", "-qm", msg]);
    git(fx, &["rev-parse", "HEAD"])
}
fn youngest(fx: &SvnFixture) -> u64 {
    let out = Command::new("svnlook")
        .args(["youngest", &fx.repo().to_string_lossy()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
fn event(fx: &SvnFixture, kind: &str, at_ms: i64, paths: &[&str], revision: Option<u64>) {
    write_event(
        &fx.wc_str(),
        &TsvnEvent {
            version: 1,
            kind: kind.to_string(),
            at_ms,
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

fn healthy() -> fault::Armed {
    fault::pretend_hook_health(HookHealth::Healthy { block_leaks: true })
}
fn unhooked() -> fault::Armed {
    fault::pretend_hook_health(HookHealth::NotRegistered)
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

/// 30 行的 `Code/A.cs` 进 SVN 并跟进，作为基线。
fn seeded() -> (SvnFixture, Vec<String>) {
    let fx = hybrid_with_colleague();
    let base = lines(30);
    write(&fx, F, &text(&base));
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "seed", "--non-interactive", "--", F],
    );
    let _h = healthy();
    done(&fx);
    (fx, base)
}

fn done(fx: &SvnFixture) -> FollowReport {
    match follow(&fx.wc_str(), "probe").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message)) {
        FollowOutcome::Done { report } => *report,
        other => panic!("应当 Done：{other:?}"),
    }
}

/// 手工按组提交：磁盘写成 `target`，svn commit 这一个文件，写回 `head`。`events` 时与 jkk 计划的
/// 做法相同：提交前写快照（失焦快照的写法），再写一对 Pre / Post。
fn by_hand(fx: &SvnFixture, target: &str, head: &str, events: bool) -> u64 {
    write(fx, F, target);
    let t = now_ms();
    if events {
        write_mark(&fx.wc_str()).unwrap();
        // 快照的时刻要早于 Pre：同一毫秒内分不出先后
        std::thread::sleep(std::time::Duration::from_millis(5));
        event(fx, "pre_commit", now_ms(), &[F], None);
    }
    svn_cmd(
        &fx.wc(),
        &[
            "commit",
            "--depth=empty",
            "-m",
            "[featureA] by hand",
            "--non-interactive",
            "--",
            F,
        ],
    );
    let r = youngest(fx);
    if events {
        event(fx, "post_commit", now_ms().max(t + 1), &[F], Some(r));
    }
    write(fx, F, head);
    r
}

fn branch_subjects(fx: &SvnFixture) -> Vec<String> {
    let out = git(fx, &["log", "--reverse", "--format=%s", "svn/base..HEAD"]);
    out.lines().map(str::to_string).collect()
}

fn server(fx: &SvnFixture, rev: u64) -> String {
    let out = Command::new("svnlook")
        .args([
            "cat",
            "-r",
            &rev.to_string(),
            &fx.repo().to_string_lossy(),
            F,
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

// —— Step 1：部分提交后跟进 ——

fn step1(events: bool) {
    let (fx, base) = seeded();
    let a = edit(&base, &[(2, "A2"), (3, "A3")]);
    write(&fx, F, &text(&a));
    commit_all(&fx, "[featureA] a");
    let ab = edit(&a, &[(25, "B25")]);
    write(&fx, F, &text(&ab));
    commit_all(&fx, "[featureB] b");
    let head = git(&fx, &["rev-parse", "HEAD^{tree}"]);

    let r = by_hand(&fx, &text(&a), &text(&ab), events);
    assert_eq!(server(&fx, r), text(&a), "服务器上只有 A");
    if !events {
        i_am_the_committer(&fx);
    }
    let _h = if events { healthy() } else { unhooked() };
    done(&fx);
    assert_eq!(branch_subjects(&fx), vec!["[featureB] b".to_string()]);
    assert_eq!(git(&fx, &["rev-parse", "HEAD^{tree}"]), head);
    assert_eq!(read(&fx, F), text(&ab), "磁盘不动");
}

#[test]
fn step1_partial_group_commit_then_follow_with_hooks() {
    step1(true);
}

#[test]
fn step1_partial_group_commit_then_follow_without_hooks() {
    step1(false);
}

// —— Step 2：S1 → U1 → S2 ——

fn step2(u_line: usize, s2_line: usize, events: bool) -> FollowOutcome {
    let (fx, base) = seeded();
    let s1 = edit(&base, &[(1, "S1")]);
    write(&fx, F, &text(&s1));
    commit_all(&fx, "[featureA] s1");
    let u1 = edit(&s1, &[(u_line, "U1")]);
    write(&fx, F, &text(&u1));
    commit_all(&fx, "[featureB] u1");
    let s2 = edit(&u1, &[(s2_line, "S2")]);
    write(&fx, F, &text(&s2));
    commit_all(&fx, "[featureA] s2");
    let head = git(&fx, &["rev-parse", "HEAD^{tree}"]);

    // T = BASE + S1 + S2
    let t = edit(&base, &[(1, "S1"), (s2_line, "S2")]);
    by_hand(&fx, &text(&t), &text(&s2), events);
    if !events {
        i_am_the_committer(&fx);
    }
    let _h = if events { healthy() } else { unhooked() };
    let out = follow(&fx.wc_str(), "probe").unwrap();
    if let FollowOutcome::Done { .. } = &out {
        assert_eq!(branch_subjects(&fx), vec!["[featureB] u1".to_string()]);
        assert_eq!(git(&fx, &["rev-parse", "HEAD^{tree}"]), head);
    }
    out
}

#[test]
fn step2_s1_u1_s2_far_apart_with_hooks() {
    assert!(matches!(step2(25, 10, true), FollowOutcome::Done { .. }));
}

#[test]
fn step2_s1_u1_s2_far_apart_without_hooks() {
    assert!(matches!(step2(25, 10, false), FollowOutcome::Done { .. }));
}

// 相邻、有钩子事件的那一例不留成测试：跟进把三个提交全换成 SVN 版本，U1 从分支上丢了（冲突块内按
// 「SVN 版本是最终版」放行，按组提交恰好违反这个前提）。它钉的是 F2 ① 的危险行为，决策日志 Task 0
// 记下了，按组提交因此不写 TortoiseSVN 事件，改为自己的记录（计划 Task 3b）。

#[test]
fn step2_s1_u1_s2_adjacent_without_hooks_stops_at_the_conflict() {
    // 没有钩子时停在冲突框，「用磁盘上的内容跟进」不可用（三个提交改过它）：安全但用户卡住
    match step2(10, 11, false) {
        FollowOutcome::NeedsManual { files, .. } => assert_eq!(files, vec![F.to_string()]),
        other => panic!("应当 NeedsManual：{other:?}"),
    }
}

// —— Step 3：混合工作副本里的 svn info / svn status -u ——

/// 路径统一成正斜杠：Windows 上有的 svn 输出 `Code\A.cs`，有的照抄传入的写法
/// （产品代码由 `svn_xml.rs` 的 `norm_sep` 做同一件事）。
fn svn_out(fx: &SvnFixture, args: &[&str]) -> String {
    let out = Command::new("svn")
        .current_dir(fx.wc())
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).replace('\\', "/")
}

#[test]
fn step3_info_and_status_in_a_mixed_working_copy() {
    let (fx, _) = seeded();
    // 同事改 B，wc1 只更新 B：A 停在旧 revision，B 在新 revision（混合）
    fx.colleague_commits("Code/B.cs", "b2\n");
    svn_cmd(
        &fx.wc(),
        &["update", "--non-interactive", "--", "Code/B.cs"],
    );
    // 同事再改 A：A 过期
    fx.colleague_commits(F, "colleague\n");
    let st = svn_out(
        &fx,
        &[
            "status",
            "-u",
            "--xml",
            "--depth=empty",
            "--",
            F,
            "Code/B.cs",
        ],
    );
    // A 过期：`<entry>` 里有 `<repos-status item="modified">`。B 没过期：`--depth=empty` 下
    // `<target>` 里根本没有 `<entry>`（2026-12-17 实测，svn 1.14），不是 item="none"
    let a_target = st
        .split("<target")
        .find(|e| e.contains("Code/A.cs"))
        .unwrap();
    let b_target = st
        .split("<target")
        .find(|e| e.contains("Code/B.cs"))
        .unwrap();
    assert!(a_target.contains("<repos-status"), "{a_target}");
    assert!(a_target.contains("item=\"modified\""), "{a_target}");
    assert!(!b_target.contains("<entry"), "{b_target}");
    // 混合工作副本里 `svn info` 的 `entry@revision` 就是逐文件的工作副本 revision
    let info = svn_out(&fx, &["info", "--xml", "--", F, "Code/B.cs"]);
    // 属性顺序不固定（同一次输出里 A 是 path 在前，B 是 revision 在前），只能按名字取
    assert_eq!(entry_rev(&info, F), Some(2), "{info}");
    assert_eq!(entry_rev(&info, "Code/B.cs"), Some(3), "{info}");
}

/// `<entry ...>` 开始标签里按名字取 `revision`。
fn entry_rev(xml: &str, path: &str) -> Option<u64> {
    xml.split("<entry").skip(1).find_map(|e| {
        let tag = &e[..e.find('>')?];
        let attr = |name: &str| {
            let i = tag.find(&format!("{name}=\""))? + name.len() + 2;
            Some(tag[i..i + tag[i..].find('"')?].to_string())
        };
        (attr("path")? == path).then(|| attr("revision")?.parse().ok())?
    })
}

// —— Step 4：新增文件 ——

#[test]
fn step4_added_file_in_versioned_parent_and_revert_keeps_it_on_disk() {
    let (fx, _) = seeded();
    write(&fx, "Code/New.cs", "new\n");
    svn_cmd(
        &fx.wc(),
        &[
            "add",
            "--depth=empty",
            "--non-interactive",
            "--",
            "Code/New.cs",
        ],
    );
    svn_cmd(
        &fx.wc(),
        &[
            "revert",
            "--depth=empty",
            "--non-interactive",
            "--",
            "Code/New.cs",
        ],
    );
    assert_eq!(read(&fx, "Code/New.cs"), "new\n", "撤销登记不删文件");
    svn_cmd(
        &fx.wc(),
        &[
            "add",
            "--depth=empty",
            "--non-interactive",
            "--",
            "Code/New.cs",
        ],
    );
    svn_cmd(
        &fx.wc(),
        &[
            "commit",
            "--depth=empty",
            "-m",
            "new",
            "--non-interactive",
            "--",
            "Code/New.cs",
        ],
    );
    assert!(svn_out(&fx, &["status", "--", "Code/New.cs"])
        .trim()
        .is_empty());
}

#[test]
fn step4_added_file_in_unversioned_parent_needs_the_parent_as_a_target() {
    let (fx, _) = seeded();
    std::fs::create_dir_all(fx.wc().join("Code/Sub")).unwrap();
    write(&fx, "Code/Sub/New.cs", "new\n");
    svn_cmd(
        &fx.wc(),
        &[
            "add",
            "--depth=empty",
            "--non-interactive",
            "--",
            "Code/Sub",
            "Code/Sub/New.cs",
        ],
    );
    // 只给文件、不给父目录：svn 拒绝（父目录未提交）
    let only_file = Command::new("svn")
        .current_dir(fx.wc())
        .args([
            "commit",
            "--depth=empty",
            "-m",
            "x",
            "--non-interactive",
            "--",
            "Code/Sub/New.cs",
        ])
        .output()
        .unwrap();
    assert!(!only_file.status.success());
    svn_cmd(
        &fx.wc(),
        &[
            "commit",
            "--depth=empty",
            "-m",
            "x",
            "--non-interactive",
            "--",
            "Code/Sub",
            "Code/Sub/New.cs",
        ],
    );
}
