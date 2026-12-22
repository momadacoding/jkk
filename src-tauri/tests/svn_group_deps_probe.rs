#![allow(clippy::unwrap_used, clippy::panic, clippy::print_stderr)] // 测试里 unwrap / panic 即断言，见 clippy.toml；跳过时打印原因
//! 按组提交 PR2 的外部工具实测（计划 `2026-12-20-svn-group-commit-pr2.md` Task 0 Step 3–5），留作回归测试：
//! 断言写的是实际观察到的形状，git 或 LuaJIT 的行为变了会先在这里红。
//!
//! tree-sitter 的形状探针在 `jkk-core` 的 `engine::svn_group_parse` 单元测试里（这边直接用 tree-sitter
//! 的类型就得给 app 也加依赖）。
//!
//! LuaJIT 的几条在找不到 `luajit` 时跳过并打印原因，不算失败：Windows 开发机上多半没装。

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// spec §5.2 的命令：内容只从 stdin 进，只 `loadstring` 不调用，chunk 名走环境变量。
const LJ_SCRIPT: &str = r#"local s=io.read("*a") local f,e=loadstring(s,"="..(os.getenv("JKK_CHUNK") or "?")) if not f then io.stderr:write(e) os.exit(1) end"#;

fn luajit() -> Option<&'static str> {
    let ok = Command::new("luajit")
        .arg("-v")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("跳过：PATH 上没有 luajit");
    }
    ok.then_some("luajit")
}

fn lj(dir: &Path, chunk: &str, src: &[u8]) -> (i32, String) {
    let mut child = Command::new(luajit().unwrap())
        .args(["-e", LJ_SCRIPT])
        .env("JKK_CHUNK", chunk)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(src).unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

#[test]
fn luajit_reports_the_unclosed_block_line() {
    if luajit().is_none() {
        return;
    }
    let d = TempDir::new().unwrap();
    let src = b"local M = {}\nfunction M.a()\n  if x then\n    y()\n  end\n\nreturn M\n";
    let (code, err) = lj(d.path(), "main.lua", src);
    assert_eq!(code, 1);
    assert_eq!(
        err,
        "main.lua:8: 'end' expected (to close 'function' at line 2) near '<eof>'"
    );
}

#[test]
fn luajit_rejects_lua_53_syntax_and_accepts_bom_shebang_and_odd_bytes() {
    if luajit().is_none() {
        return;
    }
    let d = TempDir::new().unwrap();
    assert_eq!(
        lj(d.path(), "a.lua", b"local x = 7 // 2\n"),
        (1, "a.lua:1: unexpected symbol near '/'".into())
    );
    assert_eq!(
        lj(d.path(), "a.lua", b"local a <const> = 1\n"),
        (1, "a.lua:1: unexpected symbol near '<'".into())
    );
    for ok in [
        &b"\xef\xbb\xbfreturn 1\n"[..],
        b"#!/usr/bin/lua\nreturn 1\n",
        b"local s = \"\xc4\xe3\xba\xc3\"\n",
        b"",
        b"-- only a comment\n",
    ] {
        assert_eq!(lj(d.path(), "a.lua", ok), (0, String::new()), "{ok:?}");
    }
    // chunk 名里的空格原样回来
    assert_eq!(
        lj(d.path(), "Code/a x.lua", b"x = = 1\n"),
        (1, "Code/a x.lua:1: unexpected symbol near '='".into())
    );
    // 中文只在 Unix 上原样回来：Windows 的 `os.getenv` 按 ANSI 代码页转，代码页 1252 上成了 `??`
    // （2026-12-23 实测）。产品代码因此把 chunk 名固定为 ASCII 的 `jkk`，路径自己记
    #[cfg(unix)]
    assert_eq!(
        lj(d.path(), "Code/中文 x.lua", b"x = = 1\n"),
        (1, "Code/中文 x.lua:1: unexpected symbol near '='".into())
    );
}

#[test]
fn luajit_does_not_run_the_content() {
    if luajit().is_none() {
        return;
    }
    let d = TempDir::new().unwrap();
    assert_eq!(lj(d.path(), "a.lua", b"os.exit(7)\n"), (0, String::new()));
    assert_eq!(
        lj(
            d.path(),
            "a.lua",
            b"io.open(\"pwned\",\"w\"):write(\"x\")\n"
        ),
        (0, String::new())
    );
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
}

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}
fn git_ok(dir: &Path, args: &[&str]) -> String {
    let o = git(dir, args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
fn repo() -> TempDir {
    let d = TempDir::new().unwrap();
    git_ok(d.path(), &["init", "-q"]);
    git_ok(d.path(), &["config", "user.email", "t@t"]);
    git_ok(d.path(), &["config", "user.name", "t"]);
    d
}
fn put(d: &Path, rel: &str, s: &str) {
    let p = d.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}
fn commit(d: &Path, msg: &str) -> String {
    git_ok(d, &["add", "-A"]);
    git_ok(d, &["commit", "-qm", msg]);
    git_ok(d, &["rev-parse", "HEAD"])
}

/// `-z -o`：每个匹配一条 `<tree>:<path>\0<名字>\n`；`-w` 只匹配整词，同一行两次出两条；
/// pathspec 的 `:(icase)` 让 `*.cs` 也匹配 `D.CS`；没匹配退出 1。
#[test]
fn git_grep_shape() {
    let d = repo();
    put(
        d.path(),
        "Code/a.lua",
        "Show() ShowAll() Show()\nNewFromB\n",
    );
    put(d.path(), "Code/中文 dir/b c.lua", "x:Show()\n");
    put(d.path(), "Code/D.CS", "Show\n");
    put(d.path(), "Code/e.txt", "Show\n");
    commit(d.path(), "x");
    let tree = git_ok(d.path(), &["rev-parse", "HEAD^{tree}"]);
    let o = git(
        d.path(),
        &[
            "grep",
            "-z",
            "-o",
            "-w",
            "-F",
            "-e",
            "Show",
            "-e",
            "NewFromB",
            &tree,
            "--",
            ":(icase)*.lua",
            ":(icase)*.cs",
        ],
    );
    assert!(o.status.success());
    let mut got: Vec<(String, String)> = o
        .stdout
        .split(|b| *b == b'\n')
        .filter(|r| !r.is_empty())
        .map(|r| {
            let s = String::from_utf8_lossy(r).to_string();
            let (path, name) = s.split_once('\0').unwrap();
            (
                path.strip_prefix(&format!("{tree}:")).unwrap().to_string(),
                name.to_string(),
            )
        })
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("Code/D.CS".into(), "Show".into()),
            ("Code/a.lua".into(), "NewFromB".into()),
            ("Code/a.lua".into(), "Show".into()),
            ("Code/a.lua".into(), "Show".into()),
            ("Code/中文 dir/b c.lua".into(), "Show".into()),
        ]
    );
    let none = git(
        d.path(),
        &[
            "grep",
            "-z",
            "-o",
            "-w",
            "-F",
            "-e",
            "Nope",
            &tree,
            "--",
            ":(icase)*.lua",
        ],
    );
    assert_eq!(none.status.code(), Some(1));
    assert!(none.stdout.is_empty());
}

/// `-S` 只认「出现次数变了」的提交：加名字的那个算，之后在同一行上改别处的不算；`-G` 两个都算。
/// L2 用 `-S` 找「是谁加了这个名字」。
#[test]
fn git_log_pickaxe_shape() {
    let d = repo();
    put(d.path(), "seed.txt", "x\n");
    commit(d.path(), "seed");
    put(d.path(), "u.lua", "function Util.NewFromB() end\n");
    let add = commit(d.path(), "addB");
    put(d.path(), "u.lua", "function Util.NewFromB() return 1 end\n");
    let modify = commit(d.path(), "modB");
    let s = git_ok(
        d.path(),
        &["log", "--format=%H", "-SNewFromB", "--", "u.lua"],
    );
    assert_eq!(s, add);
    let g = git_ok(
        d.path(),
        &["log", "--format=%H", "-GNewFromB", "--", "u.lua"],
    );
    assert_eq!(g, format!("{modify}\n{add}"));
}
