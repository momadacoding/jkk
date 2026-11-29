#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 「更新」接管外部 update（计划 A16）时，锁内问几次服务器（`svn status -u`）。
//!
//! 第 75 号 issue（PR 第 49 条第二轮 review 第 9 条）：锁内复核问一次，重建基线之后的复核又问一次。
//! 重建基线不碰工作副本，服务器那一侧的答案不会因它而变，第二次只是多一次网络往返。
//!
//! 单独一个测试二进制，理由同 `svn_sync_preview_scan_budget.rs`：全局的性能记录器一个进程只能装一次。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::perf::{self, PerfLog};
use app_lib::engine::svn_sync_check::preview_sync_in;
use app_lib::engine::svn_sync_in::{run_sync_in, SyncInExpect, SyncInOutcome};
use svn_fixtures::hybrid_with_colleague;

/// 真的起了进程的 `svn status -u`。
fn server_asks(log: &std::path::Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["kind"] == "proc" && v["meta"]["cached"] != true)
        .filter(|v| v["name"] == "svn status")
        .filter(|v| {
            v["meta"]["flags"]
                .as_array()
                .is_some_and(|a| a.iter().any(|f| f == "-u"))
        })
        .count()
}

#[test]
fn a_catch_up_asks_the_server_once_inside_the_lock() {
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    // TortoiseSVN 在项目根点 update 的等价物
    svn_fixtures::svn_cmd(
        &fx.wc(),
        &["update", "--accept", "postpone", "--non-interactive"],
    );
    let log = fx.path().join("perf.jsonl");
    assert!(perf::install(PerfLog::create(log.clone()).unwrap()));

    let before = server_asks(&log);
    let p = preview_sync_in(&fx.wc_str()).unwrap();
    assert_eq!(p.catch_up_rev, Some(2), "前提：这次要接管");
    assert_eq!(server_asks(&log) - before, 1, "预览问一次");

    let before = server_asks(&log);
    let out = run_sync_in(
        &fx.wc_str(),
        &SyncInExpect {
            orig_branch: p.orig_branch,
            orig_head: p.orig_head,
            baseline_oid: p.baseline_oid,
            confirmed_outside: p.outside_changes,
        },
    )
    .unwrap();
    assert_eq!(out, SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(
        server_asks(&log) - before,
        1,
        "锁内复核问一次；重建基线之后的复核沿用那次的答案"
    );
}
