#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! F2 ① 核对（`supersede_plan`）读 blob 起了几个 git 进程（计划 `2026-12-02-follow-speedup-2.md` §3.2）。
//!
//! 2026-12-02 Client 仓库那次跟进：7 个文件的核对起了 28 个 `cat-file`、2 个 `hash-object`，每个
//! 57–200 ms。这里把「读 blob 的进程数不随文件数增长」钉住：自己用 TortoiseSVN 交了的文件，覆盖
//! 两个本地提交里的多个文件（各含一个新文件），整次跟进的 `cat-file` 不超过 2 个、`hash-object` 不超过 2 个
//! （空 blob 一个，核对磁盘内容的 `--stdin-paths` 一个）。
//!
//! 单独一个测试二进制，理由同 `svn_follow_scan_budget.rs`：全局的性能记录器一个进程只能装一次。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::perf::{self, PerfLog};
use app_lib::engine::svn_config::{read_config, write_config};
use app_lib::engine::svn_follow::{follow, FollowOutcome};
use app_lib::engine::svn_follow_mark::write_mark;
use std::collections::BTreeMap;
use std::process::Command;
use svn_fixtures::{hybrid_with_colleague, svn_cmd, SvnFixture};

/// 每个本地提交改的已有文件个数。
const FILES: usize = 4;

/// 记录文件里 `since` 之后真的起了的 git 进程，按 `git <sub>` 计数。
fn git_procs(log: &std::path::Path, since: usize) -> BTreeMap<String, usize> {
    let mut n = BTreeMap::new();
    for line in std::fs::read_to_string(log).unwrap().lines().skip(since) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let name = v["name"].as_str().unwrap_or("");
        if v["kind"] == "proc" && name.starts_with("git ") && v["cached"] != true {
            *n.entry(name.to_string()).or_insert(0) += 1;
        }
    }
    n
}

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args)
        .unwrap_or_else(|e| panic!("git {args:?}: {}", e.message))
        .trim()
        .to_string()
}

fn write(fx: &SvnFixture, rel: &str, s: &str) {
    let p = fx.wc().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

/// 「我」= wc1 里提交的作者（file:// 下就是系统用户），同 `svn_follow.rs` 的 `i_commit`。
fn i_commit(fx: &SvnFixture) {
    let out = Command::new("svn")
        .current_dir(fx.wc())
        .args([
            "info",
            "--show-item",
            "last-changed-author",
            "--",
            "Code/A.cs",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let me = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let mut cfg = read_config(&fx.wc_str()).unwrap();
    cfg.svn_user = Some(me);
    write_config(&fx.wc_str(), &cfg).unwrap();
}

#[test]
fn supersede_check_reads_blobs_in_a_fixed_number_of_git_processes() {
    let fx = hybrid_with_colleague();
    i_commit(&fx);
    let names: Vec<String> = (0..FILES).map(|i| format!("Code/F{i}.cs")).collect();
    // 先让这些文件在 SVN 上有一版，基线里也有
    for n in &names {
        write(&fx, n, "head\nmiddle\ntail\n");
    }
    let mut add: Vec<&str> = vec!["add", "--non-interactive", "--"];
    add.extend(names.iter().map(String::as_str));
    svn_cmd(&fx.wc(), &add);
    let mut ci: Vec<&str> = vec!["commit", "-m", "files", "--non-interactive", "--"];
    ci.extend(names.iter().map(String::as_str));
    svn_cmd(&fx.wc(), &ci);
    let o = follow(&fx.wc_str(), "op0").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    assert!(matches!(o, FollowOutcome::Done { .. }), "前提：{o:?}");

    // 两个本地提交：第一个改每个文件的头一行，第二个改末一行，各加一个新文件
    for n in &names {
        write(&fx, n, "HEAD\nmiddle\ntail\n");
    }
    write(&fx, "Code/New.cs", "new\n");
    git(&fx, &["add", "-A", "Code"]);
    git(&fx, &["commit", "-qm", "第一个"]);
    for n in &names {
        write(&fx, n, "HEAD\nmiddle\nTAIL\n");
    }
    write(&fx, "Code/New2.cs", "new2\n");
    git(&fx, &["add", "-A", "Code"]);
    git(&fx, &["commit", "-qm", "第二个"]);
    // 磁盘上再各改中间一行，用 TortoiseSVN 全部提交：两个提交的改动都在 SVN 版本里
    for n in &names {
        write(&fx, n, "HEAD\nMIDDLE\nTAIL\n");
    }
    // 新文件磁盘上也再加一行：与提交里的不同才会真的核对（父版本是空 blob）
    write(&fx, "Code/New.cs", "new\nmore\n");
    write(&fx, "Code/New2.cs", "new2\nmore\n");
    write_mark(&fx.wc_str()).unwrap();
    svn_cmd(
        &fx.wc(),
        &[
            "add",
            "--non-interactive",
            "--",
            "Code/New.cs",
            "Code/New2.cs",
        ],
    );
    let mut ci: Vec<&str> = vec!["commit", "-m", "tortoise", "--non-interactive", "--"];
    ci.extend(names.iter().map(String::as_str));
    ci.push("Code/New.cs");
    ci.push("Code/New2.cs");
    svn_cmd(&fx.wc(), &ci);

    let log = fx.path().join("perf.jsonl");
    assert!(perf::install(PerfLog::create(log.clone()).unwrap()));
    let since = std::fs::read_to_string(&log).unwrap().lines().count();
    let out = follow(&fx.wc_str(), "op1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let FollowOutcome::Done { report } = out else {
        panic!("应当 Done：{out:?}");
    };
    let procs = git_procs(&log, since);
    println!("git processes during follow: {procs:#?}");
    // 前提：两个提交都换成了 SVN 版本、变空丢弃，核对真的逐个文件做了
    assert_eq!(report.dropped.len(), 2, "前提：{report:#?}");
    assert!(report.not_rewritten.is_empty(), "前提：{report:#?}");
    assert_eq!(
        procs.get("git merge-file").copied().unwrap_or(0),
        2 * FILES + 2,
        "前提：每个提交改的每个文件都 merge-file 核对了一次 {procs:#?}"
    );
    assert!(
        procs.get("git cat-file").copied().unwrap_or(0) <= 2,
        "读 blob 应当只起两个 cat-file（量大小、读内容） {procs:#?}"
    );
    // 另有一个是核对磁盘内容的 `hash-object --stdin-paths`，每次跟进固定一次（改动前共 3 个：
    // 空 blob 每个有新文件的提交算一次）
    assert!(
        procs.get("git hash-object").copied().unwrap_or(0) <= 2,
        "空 blob 整次只算一次 {procs:#?}"
    );
}
