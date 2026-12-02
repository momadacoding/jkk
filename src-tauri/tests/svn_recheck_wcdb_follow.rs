#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 跟进的发布前复核遇到只含被忽略文件的受控目录时，真的走 wc.db、不退回 `svn status`
//! （计划 `2026-12-02-follow-speedup-2.md` §3.1 与验收第 1 条；独立 review 第 5 条）。
//!
//! 单独一个测试二进制，理由同 `svn_follow_scan_budget.rs`：全局的性能记录器一个进程只能装一次。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::perf::{self, PerfLog};
use app_lib::engine::svn_follow::{follow_auto, AutoFollowOutcome};
use app_lib::engine::svn_sync::{check_sync, SyncVerdict};
use app_lib::engine::svn_wcdb::node_statuses;
use svn_fixtures::{hybrid_with_colleague, svn_cmd};

#[test]
fn the_recheck_reads_wc_db_when_a_directory_holds_only_ignored_files() {
    let fx = hybrid_with_colleague();
    let svn = |args: &[&str]| {
        let mut a = args.to_vec();
        a.push("--non-interactive");
        svn_cmd(&fx.wc(), &a);
    };
    // 现场那样的目录：受控、设了 svn:ignore，里面只有被忽略的文件
    std::fs::create_dir_all(fx.wc().join("Code/ProjectData")).unwrap();
    svn(&["add", "Code/ProjectData"]);
    svn(&["propset", "svn:ignore", "*.asset", "Code/ProjectData"]);
    svn(&["commit", "-m", "project data dir"]);
    svn(&["update"]);
    std::fs::write(fx.wc().join("Code/ProjectData/Data.asset"), "x\n").unwrap();
    // 前提：不确认的话复核会整次退回，测的正是现场那一类
    let why = node_statuses(&fx.wc_str(), &["Code/".to_string()]).unwrap_err();
    assert!(why.starts_with("受控目录里只有 svn 不管的条目："), "{why}");

    fx.colleague_commits("Code/A.cs", "colleague\n");
    svn(&["update"]);
    let log = fx.path().join("perf.jsonl");
    assert!(perf::install(PerfLog::create(log.clone()).unwrap()));
    let out =
        follow_auto(&fx.wc_str(), "op1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    assert!(matches!(out, AutoFollowOutcome::Done { .. }), "{out:?}");
    assert_eq!(
        check_sync(&fx.wc_str()).unwrap().verdict,
        SyncVerdict::InSync
    );

    let reads: Vec<serde_json::Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["name"] == "wc.db node status")
        .collect();
    assert!(!reads.is_empty(), "复核读了 wc.db");
    for r in &reads {
        assert_eq!(r["ok"], true, "没有退回：{r}");
        assert!(
            r["meta"]["confirmedDirs"].as_u64().unwrap_or(0) >= 1,
            "确认放行了那个目录：{r}"
        );
    }
}
