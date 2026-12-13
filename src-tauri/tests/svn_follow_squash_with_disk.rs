#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 三个提交各改一行、SVN 上同事把这三行都改了、在 SVN 里合好之后：
//! 不合并提交时「用磁盘上的内容跟进」不可用；把三个提交合成一个（squash）之后可用。
//!
//! 现场：基线 10 行；c1/c2/c3 分别把第 1/2/3 行改成 a/b/c；同事改成 aa/bb/cc；
//! `svn update` 冲突，磁盘写成 aa/b/cc 后 `svn resolve`。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_follow::{
    follow, follow_with_disk, ConflictDetail, DiskVerdict, FollowOutcome, FollowReport,
};
use std::process::Command;
use std::time::SystemTime;
use svn_fixtures::{hybrid_with_colleague, svn_cmd, SvnFixture};

const A: &str = "Code/A.cs";

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args)
        .unwrap_or_else(|e| panic!("git {args:?}: {}", e.message))
        .trim()
        .to_string()
}
fn oid(fx: &SvnFixture, rev: &str) -> String {
    git(fx, &["rev-parse", rev])
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    std::fs::write(fx.wc().join(rel), s).unwrap();
}
fn read(fx: &SvnFixture, rel: &str) -> String {
    std::fs::read_to_string(fx.wc().join(rel)).unwrap()
}
fn mtime(fx: &SvnFixture, rel: &str) -> SystemTime {
    std::fs::metadata(fx.wc().join(rel))
        .unwrap()
        .modified()
        .unwrap()
}

/// 同事的 revision 改成别人的名字：file:// 下作者都是系统用户，不改就会被当成「我提交的」。
fn colleague(fx: &SvnFixture, body: &str) {
    fx.colleague_commits(A, body);
    let out = Command::new("svnlook")
        .args(["youngest", &fx.repo().to_string_lossy()])
        .output()
        .unwrap();
    let rev = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let f = fx.path().join(format!("author-{rev}.txt"));
    std::fs::write(&f, "colleague").unwrap();
    let out = Command::new("svnadmin")
        .args([
            "setrevprop",
            &fx.repo().to_string_lossy(),
            "-r",
            &rev,
            "svn:author",
            &f.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
}

/// 10 行（第 n 行是 `n`），`repl` 替换某些行。
fn lines(repl: &[(usize, &str)]) -> String {
    (1..=10)
        .map(|n| match repl.iter().find(|(k, _)| *k == n) {
            Some((_, v)) => format!("{v}\n"),
            None => format!("{n}\n"),
        })
        .collect()
}
fn resolved() -> String {
    lines(&[(1, "aa"), (2, "b"), (3, "cc")])
}

fn run(fx: &SvnFixture) -> FollowOutcome {
    follow(&fx.wc_str(), "op1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}
fn with_disk(fx: &SvnFixture, files: &[&str]) -> FollowOutcome {
    let files: Vec<String> = files.iter().map(|s| s.to_string()).collect();
    follow_with_disk(&fx.wc_str(), "op2", &files, &oid(fx, "svn/base"), &[])
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
        .0
}
fn done(o: FollowOutcome) -> FollowReport {
    match o {
        FollowOutcome::Done { report } => *report,
        other => panic!("应当 Done：{other:?}"),
    }
}
fn manual(o: FollowOutcome) -> (bool, Vec<ConflictDetail>) {
    match o {
        FollowOutcome::NeedsManual {
            disk_ready,
            details,
            stale_disk,
            ..
        } => {
            assert!(!stale_disk);
            (disk_ready, details)
        }
        other => panic!("应当 NeedsManual：{other:?}"),
    }
}

/// 搭到「SVN 里合好并 Resolved」为止。返回 (c1 的父提交, c3)。
fn three_commits_resolved_in_svn() -> (SvnFixture, String, String) {
    let fx = hybrid_with_colleague();
    colleague(&fx, &lines(&[]));
    svn_cmd(&fx.wc(), &["update", "--non-interactive", "--", A]);
    assert!(
        matches!(run(&fx), FollowOutcome::Done { .. }),
        "先把 10 行版本跟进来"
    );
    let before = oid(&fx, "HEAD");

    write(&fx, A, &lines(&[(1, "a")]));
    git(&fx, &["commit", "-qam", "c1"]);
    write(&fx, A, &lines(&[(1, "a"), (2, "b")]));
    git(&fx, &["commit", "-qam", "c2"]);
    write(&fx, A, &lines(&[(1, "a"), (2, "b"), (3, "c")]));
    git(&fx, &["commit", "-qam", "c3"]);
    let c3 = oid(&fx, "HEAD");

    colleague(&fx, &lines(&[(1, "aa"), (2, "bb"), (3, "cc")]));
    svn_cmd(&fx.wc(), &["update", "--non-interactive", "--", A]);
    assert!(
        read(&fx, A).contains("<<<<<<<"),
        "SVN 报了冲突：{}",
        read(&fx, A)
    );

    write(&fx, A, &resolved());
    svn_cmd(
        &fx.wc(),
        &[
            "resolve",
            "--accept",
            "working",
            "--non-interactive",
            "--",
            A,
        ],
    );
    (fx, before, c3)
}

/// 用 git 命令把 c1..c3 合成一个提交：HEAD 退回 c1 的父提交，索引里仍是 c3 的内容。
fn squash(fx: &SvnFixture, onto: &str) -> String {
    git(fx, &["reset", "--soft", onto]);
    git(fx, &["commit", "-qm", "c1+c2+c3"]);
    oid(fx, "HEAD")
}

fn assert_followed_with_disk(fx: &SvnFixture, squashed: &str) {
    let before = mtime(fx, A);
    let rep = done(with_disk(fx, &[A]));
    assert_eq!(
        rep.disk_resolved,
        vec![(squashed.to_string(), vec![A.to_string()])]
    );
    assert_eq!(oid(fx, "HEAD^"), oid(fx, "svn/base"), "提交挂在新基线上");
    assert_eq!(git(fx, &["log", "-1", "--format=%s"]), "c1+c2+c3");
    assert_eq!(
        git(fx, &["show", &format!("HEAD:{A}")]),
        resolved().trim_end()
    );
    assert_eq!(read(fx, A), resolved(), "磁盘没被改写");
    assert_eq!(mtime(fx, A), before, "连修改时间都没动");
    assert_eq!(
        git(fx, &["status", "--porcelain", "--", "Code"]),
        "",
        "本地改动里没有它了"
    );
}

#[test]
fn three_commits_leave_only_manual_follow() {
    let (fx, _, c3) = three_commits_resolved_in_svn();
    let (ready, details) = manual(run(&fx));
    assert!(!ready);
    assert_eq!(details.len(), 1, "{details:?}");
    assert_eq!(details[0].path, A);
    let c1 = oid(&fx, "HEAD~2");
    assert_eq!(
        details[0].commit.as_deref(),
        Some(c1.as_str()),
        "停在第一个提交 c1"
    );
    match &details[0].disk {
        Some(DiskVerdict::Refused { reason }) => {
            eprintln!("不能用磁盘内容的原因：{reason}");
            assert!(reason.contains("3 个提交改过它"), "{reason}");
        }
        other => panic!("应当不能用：{other:?}"),
    }
    assert_eq!(oid(&fx, "HEAD"), c3, "分支不动");
}

#[test]
fn squashed_before_follow_can_follow_with_disk_content() {
    let (fx, base, _) = three_commits_resolved_in_svn();
    let s = squash(&fx, &base);
    let (ready, details) = manual(run(&fx));
    assert!(ready, "{details:?}");
    assert_eq!(details[0].disk, Some(DiskVerdict::Usable));
    assert_followed_with_disk(&fx, &s);
}

#[test]
fn squashed_after_a_refused_follow_can_follow_with_disk_content() {
    // 真实顺序：先点「跟进」看到不能用，再去合并提交，回来再点「跟进」
    let (fx, base, _) = three_commits_resolved_in_svn();
    assert!(!manual(run(&fx)).0);
    let s = squash(&fx, &base);
    let (ready, details) = manual(run(&fx));
    assert!(ready, "{details:?}");
    assert_followed_with_disk(&fx, &s);
}
