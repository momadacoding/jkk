#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 按组提交 L1 / L2 共用的读 blob 部分（计划 `2026-12-20-svn-group-commit-pr2.md` Task 1）。
//! `lang_of` 与 `parse` 的用例在 `jkk-core` 的单元测试里。

use app_lib::engine::svn_group_parse::{blobs_in_tree, lang_of, parse, read_blobs, Lang};
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
fn repo() -> TempDir {
    let d = TempDir::new().unwrap();
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["config", "user.email", "t@t"]);
    git(d.path(), &["config", "user.name", "t"]);
    git(d.path(), &["config", "core.autocrlf", "false"]);
    d
}
fn put(d: &Path, rel: &str, b: &[u8]) {
    let p = d.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b).unwrap();
}

#[test]
fn read_blobs_keeps_order_passes_none_through_and_returns_raw_bytes() {
    let d = repo();
    put(d.path(), "a.lua", b"return 1\n");
    put(d.path(), "gbk.lua", b"local s = \"\xc4\xe3\xba\xc3\"\r\n");
    put(d.path(), "bin.dat", &[0u8, 159, 146, 150, 0]);
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "x"]);
    let r = d.path().to_str().unwrap();
    let oid = |p: &str| git(d.path(), &["rev-parse", &format!("HEAD:{p}")]);
    let (a, g, b) = (oid("a.lua"), oid("gbk.lua"), oid("bin.dat"));
    let got = read_blobs(r, &[Some(&b), None, Some(&a), Some(&g), Some(&a)]).unwrap();
    assert_eq!(
        got,
        vec![
            Some(vec![0u8, 159, 146, 150, 0]),
            None,
            Some(b"return 1\n".to_vec()),
            Some(b"local s = \"\xc4\xe3\xba\xc3\"\r\n".to_vec()),
            Some(b"return 1\n".to_vec()),
        ]
    );
    // 全是 None：不起进程，照样同长度
    assert_eq!(read_blobs(r, &[None, None]).unwrap(), vec![None, None]);
    assert!(read_blobs(r, &[]).unwrap().is_empty());
}

#[test]
fn blobs_in_tree_matches_literal_paths_with_spaces_and_chinese() {
    let d = repo();
    put(d.path(), "Code/中文 dir/b c.lua", b"x\n");
    put(d.path(), "Code/[x].cs", b"y\n");
    put(d.path(), "Code/x.cs", b"z\n");
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "x"]);
    let r = d.path().to_str().unwrap();
    let tree = git(d.path(), &["rev-parse", "HEAD^{tree}"]);
    let got = blobs_in_tree(
        r,
        &tree,
        &["Code/中文 dir/b c.lua", "Code/[x].cs", "Code/none.lua"],
    )
    .unwrap();
    let keys: Vec<&str> = got.keys().map(String::as_str).collect();
    // `[x]` 按字面，不当字符类去匹配 `x.cs`
    assert_eq!(keys, vec!["Code/[x].cs", "Code/中文 dir/b c.lua"]);
    assert_eq!(
        got["Code/[x].cs"],
        git(d.path(), &["rev-parse", "HEAD:Code/[x].cs"])
    );
    // 空路径：不当成「全部」
    assert!(blobs_in_tree(r, &tree, &[]).unwrap().is_empty());
}

#[test]
fn blobs_in_tree_splits_long_path_lists() {
    let d = repo();
    let names: Vec<String> = (0..1500)
        .map(|i| format!("Code/{}/f{i:04}.lua", "d".repeat(20)))
        .collect();
    for n in &names {
        put(d.path(), n, b"x\n");
    }
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "x"]);
    let tree = git(d.path(), &["rev-parse", "HEAD^{tree}"]);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let got = blobs_in_tree(d.path().to_str().unwrap(), &tree, &refs).unwrap();
    assert_eq!(got.len(), 1500);
}

#[test]
fn lang_and_parse_are_reachable_from_the_app() {
    assert_eq!(lang_of("Code/A.cs"), Some(Lang::CSharp));
    assert!(parse(Lang::Lua, b"return 1\n").is_some());
}
