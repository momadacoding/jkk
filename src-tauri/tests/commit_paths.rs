#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 提交图按路径搜索：每个提交改了哪些文件（设计 `2026-11-30-graph-search-by-path-design.md` §4.2）。
//!
//! 进程内（libgit2 逐层比树）与退回用的 `git log` 必须给出同样的答案，所以多数场景两边都比。

use app_lib::engine::commit_paths::{read_commit_paths, read_via_cli, MAX_PATHS};
use app_lib::engine::git_read::commits_changed_paths;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git not found");
    assert!(
        out.status.success(),
        "git {args:?} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "t@t"]);
    git(dir.path(), &["config", "user.name", "T"]);
    git(dir.path(), &["config", "core.autocrlf", "false"]);
    dir
}

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn commit(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

fn s(p: &TempDir) -> &str {
    p.path().to_str().unwrap()
}

/// 一个覆盖了普通 / 根 / 合并 / 重命名 / 子目录 / 空提交的历史，返回各提交的 oid。
struct History {
    dir: TempDir,
    root: String,
    deep: String,
    side: String,
    merge: String,
    rename: String,
    empty: String,
}

fn history() -> History {
    let dir = repo();
    let d = dir.path();
    write(d, "a.txt", "a");
    write(d, "LuaScripts/Map/MapMarchMgr.lua", "1");
    write(d, "LuaScripts/Other/X.lua", "x");
    let root = commit(d, "root");
    write(d, "LuaScripts/Map/MapMarchMgr.lua", "2");
    let deep = commit(d, "deep");
    git(d, &["checkout", "-q", "-b", "side"]);
    write(d, "side.txt", "s");
    let side = commit(d, "side");
    git(d, &["checkout", "-q", "main"]);
    write(d, "main.txt", "m");
    commit(d, "main");
    git(d, &["merge", "-q", "--no-ff", "side", "-m", "merge"]);
    let merge = git(d, &["rev-parse", "HEAD"]);
    git(d, &["mv", "a.txt", "renamed.txt"]);
    let rename = commit(d, "rename");
    let empty = commit(d, "empty");
    History {
        dir,
        root,
        deep,
        side,
        merge,
        rename,
        empty,
    }
}

fn paths_of(got: &[app_lib::engine::commit_paths::CommitPaths], oid: &str) -> Vec<String> {
    got.iter()
        .find(|c| c.oid == oid)
        .unwrap_or_else(|| panic!("结果里没有 {oid}：{got:?}"))
        .paths
        .clone()
}

#[test]
fn each_commit_lists_paths_against_its_first_parent() {
    let h = history();
    let oids = vec![
        h.root.clone(),
        h.deep.clone(),
        h.side.clone(),
        h.merge.clone(),
        h.rename.clone(),
        h.empty.clone(),
    ];
    let got = read_commit_paths(s(&h.dir), &oids).unwrap();
    assert_eq!(got.len(), oids.len(), "每个 oid 一条，顺序同输入：{got:?}");
    for (c, o) in got.iter().zip(&oids) {
        assert_eq!(&c.oid, o);
        assert!(!c.truncated);
    }
    // 根提交对空树
    assert_eq!(
        paths_of(&got, &h.root),
        [
            "LuaScripts/Map/MapMarchMgr.lua",
            "LuaScripts/Other/X.lua",
            "a.txt"
        ]
    );
    // 只改子目录：相同的子树被跳过，深处的改动仍然在
    assert_eq!(paths_of(&got, &h.deep), ["LuaScripts/Map/MapMarchMgr.lua"]);
    assert_eq!(paths_of(&got, &h.side), ["side.txt"]);
    // 合并只对第一个父提交比：带进来的是 side 分支的文件
    assert_eq!(paths_of(&got, &h.merge), ["side.txt"]);
    // 不做重命名检测：旧路径和新路径都在
    assert_eq!(paths_of(&got, &h.rename), ["a.txt", "renamed.txt"]);
    assert!(paths_of(&got, &h.empty).is_empty());
}

#[test]
fn in_process_and_cli_agree() {
    let h = history();
    let oids = vec![
        h.empty.clone(),
        h.rename.clone(),
        h.merge.clone(),
        h.side.clone(),
        h.deep.clone(),
        h.root.clone(),
    ];
    let fast = commits_changed_paths(s(&h.dir), &oids).unwrap();
    let slow = read_via_cli(s(&h.dir), &oids).unwrap();
    assert_eq!(fast, slow);
}

#[test]
fn empty_oids_return_empty_without_touching_the_repo() {
    // 路径都不存在：要是真去开仓库或起 git，这里会报错
    let got = read_commit_paths("Z:/no/such/repo", &[]).unwrap();
    assert!(got.is_empty());
}

#[test]
fn unknown_oid_is_an_error() {
    let h = history();
    let bogus = "0123456789abcdef0123456789abcdef01234567".to_string();
    assert!(read_commit_paths(s(&h.dir), &[h.root.clone(), bogus]).is_err());
}

#[test]
fn submodule_pointer_falls_back_to_git_and_still_lists_it() {
    // 进程内比较碰到子模块指针整次报 unsupported（git_read.rs 的 `change`），要整批退回 git 命令
    let dir = repo();
    let d = dir.path();
    write(d, "a.txt", "a");
    let base = commit(d, "base");
    git(
        d,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{base},vendor/lib"),
        ],
    );
    write(d, "b.txt", "b");
    git(d, &["add", "b.txt"]);
    git(d, &["commit", "-q", "-m", "gitlink"]);
    let head = git(d, &["rev-parse", "HEAD"]);
    assert!(
        commits_changed_paths(s(&dir), std::slice::from_ref(&head)).is_err(),
        "前提：进程内读不了子模块指针"
    );
    let got = read_commit_paths(s(&dir), &[head.clone(), base.clone()]).unwrap();
    assert_eq!(paths_of(&got, &head), ["b.txt", "vendor/lib"]);
    assert_eq!(paths_of(&got, &base), ["a.txt"]);
}

#[test]
fn huge_commit_is_truncated() {
    let dir = repo();
    let d = dir.path();
    for i in 0..(MAX_PATHS + 3) {
        write(d, &format!("f/{i:05}.txt"), "x");
    }
    let oid = commit(d, "huge");
    let got = read_commit_paths(s(&dir), std::slice::from_ref(&oid)).unwrap();
    assert_eq!(got[0].paths.len(), MAX_PATHS);
    assert!(got[0].truncated);
    assert_eq!(got[0].paths[0], "f/00000.txt");
}
