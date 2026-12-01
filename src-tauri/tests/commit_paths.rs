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

/// 设计 §6 的性能目标：5000 条提交的纯 git 仓库，第一次搜索后 1 s 内路径到齐。
/// 手动跑：`cargo test --release --test commit_paths perf_ -- --ignored --nocapture`。
#[test]
#[ignore]
fn perf_5000_commits_in_batches_of_200() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = repo();
    let d = dir.path();
    // 一棵 20 个目录 × 100 个文件的树，之后 5000 个提交各改一个文件
    let mut s = String::from("commit refs/heads/main\ncommitter T <t@t> 0 +0000\ndata 4\ninit\n");
    for i in 0..2000 {
        s += &format!(
            "M 100644 inline d{:02}/f{:03}.txt\ndata 2\n{:02}\n",
            i % 20,
            i / 20,
            i % 100
        );
    }
    for i in 0..5000 {
        s += &format!(
            "commit refs/heads/main\ncommitter T <t@t> {} +0000\ndata 3\nc{}\nM 100644 inline d{:02}/f{:03}.txt\ndata 6\n{:06}\n",
            i + 1,
            i % 10,
            i % 20,
            i % 100,
            i
        );
    }
    let mut child = Command::new("git")
        .current_dir(d)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("git not found");
    child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    let oids: Vec<String> = git(d, &["rev-list", "main"])
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(oids.len(), 5001);

    let started = std::time::Instant::now();
    let mut total = 0;
    for batch in oids.chunks(200) {
        total += read_commit_paths(s_path(&dir), batch).unwrap().len();
    }
    let ms = started.elapsed().as_millis();
    println!("5001 个提交、每批 200：{ms} ms");
    assert_eq!(total, 5001);
}

fn s_path(p: &TempDir) -> &str {
    p.path().to_str().unwrap()
}

/// `git mktree`：从标准输入读树条目，字节原样，造得出 Windows 上建不了的文件名。
fn mktree(dir: &Path, input: &[u8]) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("git")
        .current_dir(dir)
        .arg("mktree")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("git not found");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn non_utf8_file_name_falls_back_to_git() {
    // 进程内比较碰到非 UTF-8 名字整次报 unsupported，要整批退回 git 命令（计划 Task 1 的退回用例）
    let dir = repo();
    let d = dir.path();
    write(d, "a.txt", "a");
    let base = commit(d, "base");
    let blob = git(d, &["rev-parse", "HEAD:a.txt"]);
    let mut entries = format!("100644 blob {blob}\ta.txt\n").into_bytes();
    entries.extend_from_slice(format!("100644 blob {blob}\t").as_bytes());
    entries.extend_from_slice(b"caf\xe9.txt\n"); // Latin-1 的 é，不是合法 UTF-8
    let tree = mktree(d, &entries);
    let oid = git(d, &["commit-tree", &tree, "-p", &base, "-m", "latin1"]);

    assert!(
        commits_changed_paths(s(&dir), std::slice::from_ref(&oid)).is_err(),
        "前提：进程内读不了非 UTF-8 名字"
    );
    let got = read_commit_paths(s(&dir), &[oid.clone(), base.clone()]).unwrap();
    // git 命令照样列出来；名字过一遍 from_utf8_lossy，坏的字节换成 U+FFFD
    assert_eq!(paths_of(&got, &oid), ["caf\u{fffd}.txt"]);
    assert_eq!(paths_of(&got, &base), ["a.txt"]);
}
