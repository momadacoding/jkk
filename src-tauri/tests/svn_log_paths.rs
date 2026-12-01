#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 提交图按路径搜索的 SVN 一侧（设计 `2026-11-30-graph-search-by-path-design.md` §4.3）。
//!
//! 全部在临时 svnadmin fixture 上跑；`svn log` 的 XML 用真实命令生成，不手写。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::commit_paths::MAX_PATHS;
use app_lib::engine::svn_init::{init_hybrid, InitRequest};
use app_lib::engine::svn_log_paths::{
    fetch_log_paths, paths_cache_path, read_log_paths, read_paths_cache, to_repo_paths,
    write_paths_cache, PathsCache, StoredPaths,
};
use app_lib::engine::svn_wc::WcIdentity;
use app_lib::engine::svn_xml::parse_log;
use std::fs;
use std::process::Command;
use svn_fixtures::{file_url, svn_cmd, svn_repo, SvnFixture};
use tempfile::TempDir;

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
    String::from_utf8(out.stdout).unwrap()
}

fn init(fx: &SvnFixture) {
    init_hybrid(&InitRequest {
        repo_root: fx.wc_str(),
        whitelist: vec!["Code/".to_string()],
        extensions: vec![".cs".to_string()],
    })
    .unwrap();
}

/// 在另一个 checkout 里替同事提交：r2 改 `Code/A.cs`，r3 在白名单外加 `Other/x.txt`，
/// r4 加一个名字带空格和中文的文件。
fn colleague_commits(fx: &SvnFixture) {
    let url = file_url(&fx.repo());
    svn_cmd(fx.path(), &["checkout", &url, "wc2", "--non-interactive"]);
    let wc2 = fx.path().join("wc2");
    fs::write(wc2.join("Code/A.cs"), "a2\n").unwrap();
    svn_cmd(&wc2, &["commit", "-m", "r2", "--non-interactive"]);
    fs::create_dir_all(wc2.join("Other")).unwrap();
    fs::write(wc2.join("Other/x.txt"), "x\n").unwrap();
    svn_cmd(&wc2, &["add", "Other", "--non-interactive"]);
    svn_cmd(&wc2, &["commit", "-m", "r3", "--non-interactive"]);
    fs::write(wc2.join("Code/空 格.cs"), "c\n").unwrap();
    // 不在命令行上写中文名：开发机 ACP 是 1252，svn.exe 收到的会是 `??`
    svn_cmd(&wc2, &["add", "Code", "--force", "--non-interactive"]);
    svn_cmd(&wc2, &["commit", "-m", "r4", "--non-interactive"]);
}

#[test]
fn parse_log_reads_changed_paths_only_with_verbose() {
    let fx = svn_repo();
    colleague_commits(&fx);
    let url = file_url(&fx.repo());
    let plain = parse_log(&svn_out(
        fx.path(),
        &["log", "--xml", "-r", "4:1", "--", &url],
    ))
    .unwrap();
    assert_eq!(plain.len(), 4);
    assert!(
        plain.iter().all(|e| e.paths.is_empty()),
        "不带 -v 没有路径：{plain:?}"
    );

    let verbose = parse_log(&svn_out(
        fx.path(),
        &["log", "-v", "--xml", "-r", "4:1", "--", &url],
    ))
    .unwrap();
    let by_rev = |r: u64| {
        verbose
            .iter()
            .find(|e| e.revision == r)
            .unwrap()
            .paths
            .clone()
    };
    assert_eq!(by_rev(2), ["/Code/A.cs"]);
    assert_eq!(by_rev(3), ["/Other", "/Other/x.txt"]);
    // 路径是解码后的原文，不是 %XX
    assert_eq!(by_rev(4), ["/Code/空 格.cs"]);
    let mut r1 = by_rev(1);
    r1.sort();
    assert_eq!(r1, ["/Code", "/Code/A.cs", "/Code/B.cs"]);
    // 其余字段与不带 -v 时一致
    for (a, b) in plain.iter().zip(&verbose) {
        assert_eq!(
            (a.revision, &a.author, &a.message),
            (b.revision, &b.author, &b.message)
        );
    }
}

fn unit(wc_root: &str, url: &str, uuid: &str) -> WcIdentity {
    WcIdentity {
        wc_root: wc_root.to_string(),
        url: url.to_string(),
        repos_root: "https://svn.example/repo".to_string(),
        wc_root_abspath: None,
        uuid: uuid.to_string(),
    }
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn svn_paths_map_to_local_paths_by_longest_unit_prefix() {
    let units = vec![
        unit("Client", "https://svn.example/repo/trunk/Client", "U"),
        // 嵌套 external：比外层具体
        unit("Client/Lib", "https://svn.example/repo/vendor/lib", "U"),
        // URL 是编码过的
        unit(
            "Art Res",
            "https://svn.example/repo/trunk/%E7%BE%8E%E6%9C%AF%20Res",
            "U",
        ),
        // 跨仓库：不参与
        unit("Other", "https://svn.example/repo/trunk/Other", "ANOTHER"),
    ];
    let (got, truncated) = to_repo_paths(
        &units,
        "u", // uuid 大小写不敏感
        &strs(&[
            "/trunk/Client/LuaScripts/Map/MapMarchMgr.lua",
            "/TRUNK/client/a.lua", // 前缀大小写不同
            "/vendor/lib/x.c",
            "/trunk/美术 Res/图.png",
            "/trunk/Other/o.txt",
            "/branches/foo/b.lua",
            "/trunk/ClientX/no.lua", // 只是前缀像，不在单元下
            "/trunk/Client",         // 单元根本身
            "/trunk/Client/LuaScripts/Map/MapMarchMgr.lua", // 重复
        ]),
    );
    assert!(!truncated);
    assert_eq!(
        got,
        strs(&[
            "Art Res/图.png",
            "Client",
            "Client/Lib/x.c",
            "Client/LuaScripts/Map/MapMarchMgr.lua",
            "Client/a.lua",
        ])
    );
}

#[test]
fn unit_at_repository_root_keeps_whole_path() {
    let units = vec![unit("", "https://svn.example/repo/", "U")];
    let (got, _) = to_repo_paths(&units, "U", &strs(&["/trunk/a.txt", "/"]));
    assert_eq!(got, strs(&["trunk/a.txt"]));
}

#[test]
fn too_many_paths_are_truncated() {
    let units = vec![unit("C", "https://svn.example/repo/c", "U")];
    let many: Vec<String> = (0..MAX_PATHS + 2).map(|i| format!("/c/{i:05}")).collect();
    let (got, truncated) = to_repo_paths(&units, "U", &many);
    assert!(truncated);
    assert_eq!(got.len(), MAX_PATHS);
}

fn git_dir() -> TempDir {
    let d = TempDir::new().unwrap();
    fs::create_dir_all(d.path().join(".git")).unwrap();
    d
}

#[test]
fn paths_cache_degrades_to_empty_and_round_trips() {
    let d = git_dir();
    let root = d.path().to_str().unwrap();
    assert!(read_paths_cache(root, "U").revs.is_empty(), "缺文件");

    fs::write(paths_cache_path(root), "{ not json").unwrap();
    assert!(read_paths_cache(root, "U").revs.is_empty(), "坏 JSON");

    let mut c = PathsCache::new("U");
    c.revs.insert(
        72020,
        StoredPaths {
            svn_paths: strs(&["/trunk/Client/LuaScripts/Map/MapMarchMgr.lua"]),
            truncated: false,
        },
    );
    write_paths_cache(root, &c).unwrap();
    assert_eq!(
        read_paths_cache(root, "u"),
        c,
        "往返一致，uuid 大小写不敏感"
    );
    assert!(read_paths_cache(root, "OTHER").revs.is_empty(), "uuid 不符");

    let raw = fs::read_to_string(paths_cache_path(root)).unwrap();
    fs::write(
        paths_cache_path(root),
        raw.replace("\"version\":1", "\"version\":99"),
    )
    .unwrap();
    assert!(read_paths_cache(root, "U").revs.is_empty(), "版本不认识");
}

#[test]
fn empty_revs_never_run_svn() {
    // 路径不存在：要是真去跑 svn info / svn log，这里会报错
    assert!(read_log_paths("Z:/no/such", &[]).unwrap().is_empty());
    assert!(fetch_log_paths("Z:/no/such", &[]).unwrap().is_empty());
}

#[test]
fn fetch_then_read_back_without_network() {
    let fx = svn_repo();
    init(&fx);
    colleague_commits(&fx);
    let wc = fx.wc_str();

    assert!(
        read_log_paths(&wc, &[1, 2, 3, 4]).unwrap().is_empty(),
        "还没补过"
    );

    // 999 高于 HEAD：滤掉，不让整组 No such revision
    let got = fetch_log_paths(&wc, &[4, 2, 3, 1, 999]).unwrap();
    let by_rev = |r: u64| got.iter().find(|p| p.rev == r).unwrap().paths.clone();
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(by_rev(1), strs(&["Code", "Code/A.cs", "Code/B.cs"]));
    assert_eq!(by_rev(2), strs(&["Code/A.cs"]));
    // 白名单外的改动换算后没有，但这个 revision 记下了，下次不再补
    assert!(by_rev(3).is_empty());
    assert_eq!(by_rev(4), strs(&["Code/空 格.cs"]));

    // 读回来：不联网，内容一样
    let mut back = read_log_paths(&wc, &[1, 2, 3, 4, 999]).unwrap();
    back.sort_by_key(|p| std::cmp::Reverse(p.rev));
    assert_eq!(back, got);

    // 写进的是单独的路径文件，没动历史缓存
    assert!(paths_cache_path(&wc).exists());

    // 存的是 SVN 仓库里的原始路径，白名单外的也在：以后白名单或 external 变了，按当时的单元
    // 重新换算就能搜到，不会被当初的换算结果永久挡住（独立 review 中危第 3 条）
    let uuid = svn_out(fx.path(), &["info", "--show-item", "repos-uuid", "--", &wc])
        .trim()
        .to_string();
    let cache = read_paths_cache(&wc, &uuid);
    assert_eq!(cache.revs[&3].svn_paths, strs(&["/Other", "/Other/x.txt"]));
    assert_eq!(cache.revs[&4].svn_paths, strs(&["/Code/空 格.cs"]));
}

#[test]
fn stored_raw_paths_are_converted_with_the_current_units() {
    // 路径文件里预先放一条白名单外的原始路径：读的时候按当前单元换算，丢掉不在单元下的
    let fx = svn_repo();
    init(&fx);
    let wc = fx.wc_str();
    let uuid = svn_out(fx.path(), &["info", "--show-item", "repos-uuid", "--", &wc])
        .trim()
        .to_string();
    let mut c = PathsCache::new(&uuid);
    c.revs.insert(
        1,
        StoredPaths {
            svn_paths: strs(&["/Code/A.cs", "/Other/x.txt"]),
            truncated: true,
        },
    );
    write_paths_cache(&wc, &c).unwrap();
    let got = read_log_paths(&wc, &[1]).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].paths, strs(&["Code/A.cs"]));
    assert!(got[0].truncated, "原始路径截断过，换算后仍要说明");
}

#[test]
fn svn_read_log_paths_command_never_touches_the_network() {
    // 同 `svn_read_log_never_touches_the_network`：搜索时先读本地，不能拖进网络往返
    let fx = svn_repo();
    init(&fx);
    // 仓库搬走：要是去联网，svn 会报错
    let moved = fx.path().join("repo-moved");
    fs::rename(fx.repo(), &moved).unwrap();
    let got = app_lib::commands::search::svn_read_log_paths(fx.wc_str(), vec![1]).unwrap();
    assert!(got.is_empty());
}
