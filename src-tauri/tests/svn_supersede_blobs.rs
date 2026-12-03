#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! F2 ① 核对的 blob 预读（`SupersedeBlobs`，计划 `2026-12-02-follow-speedup-2.md` §3.2）。
//!
//! 预读只是提速：同一组提交，用预读的缓存核对、与不预读（等于原来逐个起 `cat-file`）核对，结论必须
//! 逐条相同。fixture 把各种形态放在同一个提交里：能换的、只提交了一部分的、超过 8 MB 的文本与二进制、
//! 新文件（合并基础是空 blob）、UTF-16、replace ref 换掉了内容的、对象不存在的。

use app_lib::engine::git_cli::{run_git, run_git_stdin};
use app_lib::engine::svn_follow_disk::{
    parse_batch, supersede_safe, SupersedeBlobs, SupersedeCheck, SupersedeEntries,
};
use app_lib::engine::svn_replay::ReplayCodes;
use std::collections::{BTreeMap, BTreeSet};
use tempfile::TempDir;

const CODES: ReplayCodes = ReplayCodes {
    conflict: "t_conflict",
    too_old: "t_too_old",
    too_old_message: "git 太旧",
    failed: "t_failed",
};

/// 9 MB：超过核对的 8 MB 上限。
const BIG: usize = 9 * 1024 * 1024;

struct Fx {
    _dir: TempDir,
    repo: String,
    parent: String,
    commit: String,
    new_base: String,
    paths: BTreeSet<String>,
}

fn git(repo: &str, args: &[&str]) -> String {
    run_git(repo, args)
        .unwrap_or_else(|e| panic!("git {args:?}: {}", e.message))
        .trim()
        .to_string()
}

fn put(repo: &str, files: &[(&str, Vec<u8>)]) {
    for (p, body) in files {
        std::fs::write(std::path::Path::new(repo).join(p), body).unwrap();
        git(repo, &["add", "--", p]);
    }
}

/// 不经过工作区、直接按当前索引建一个提交（索引里可以有不存在的对象）。
fn commit_index(repo: &str, parent: Option<&str>, msg: &str) -> String {
    let tree = git(repo, &["write-tree", "--missing-ok"]);
    let mut args = vec!["commit-tree", tree.as_str(), "-m", msg];
    if let Some(p) = parent {
        args.extend(["-p", p]);
    }
    git(repo, &args)
}

fn blob(repo: &str, body: &[u8]) -> String {
    run_git_stdin(repo, &["hash-object", "-w", "--stdin"], body)
        .unwrap()
        .trim()
        .to_string()
}

fn utf16(s: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for u in s.encode_utf16() {
        out.extend(u.to_le_bytes());
    }
    out
}

fn fixture() -> Fx {
    let dir = TempDir::new().unwrap();
    let repo = dir.path().join("r").to_string_lossy().to_string();
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.invalid"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    let t = |s: &str| s.as_bytes().to_vec();
    let mut big_text = "line\n".repeat(BIG / 5 + 1).into_bytes();
    let mut big_bin = vec![0u8; BIG];
    big_bin[0] = 1;

    // 父提交
    put(
        &repo,
        &[
            ("ok.txt", t("a\nb\nc\n")),
            ("partial.txt", t("a\nb\nc\n")),
            ("bigtext.txt", t("small\n")),
            ("bigbin.bin", t("small\n")),
            ("bom.txt", utf16("x\n")),
            ("replaced.txt", t("r\nq\n")),
            ("same.txt", t("s\n")),
        ],
    );
    let parent = commit_index(&repo, None, "parent");

    // 本提交：每个文件都改，外加新文件和一个对象不存在的文件
    put(
        &repo,
        &[
            ("ok.txt", t("A\nb\nc\n")),
            // 末尾加的一行不在 SVN 版本里（TortoiseSVN 只交了一部分）
            ("partial.txt", t("a\nb\nc\nextra\n")),
            ("bigtext.txt", t("small2\n")),
            ("bigbin.bin", t("small2\n")),
            ("bom.txt", utf16("y\n")),
            ("replaced.txt", t("r\nq\nadd\n")),
            ("same.txt", t("s2\n")),
            ("new.txt", t("n\n")),
        ],
    );
    let ghost = "1".repeat(40);
    git(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{ghost},ghost.txt"),
        ],
    );
    let commit = commit_index(&repo, Some(&parent), "commit");

    // 新基线（SVN 版本）。ghost.txt 在这里是真实存在的另一份，核对才会去读本提交那份不存在的
    big_text.extend_from_slice(b"tail\n");
    big_bin.push(2);
    put(
        &repo,
        &[
            ("ok.txt", t("A\nb\nC\n")),
            ("partial.txt", t("A\nb\nc\n")),
            ("bigtext.txt", big_text),
            ("bigbin.bin", big_bin),
            ("bom.txt", utf16("y\nz\n")),
            ("replaced.txt", t("R\nq\n")),
            ("same.txt", t("s2\n")),
            ("new.txt", t("n\nm\n")),
            ("ghost.txt", t("g\n")),
        ],
    );
    let new_base = commit_index(&repo, Some(&commit), "svn");
    // replace ref 把新基线里 replaced.txt 的内容换成包含本提交改动的版本：不认 replace ref 时是「不换」
    // （`R q` 里没有 `add`），认了是「换」
    let orig = git(&repo, &["rev-parse", &format!("{new_base}:replaced.txt")]);
    let repl = blob(&repo, b"R\nq\nadd\n");
    git(&repo, &["replace", "-f", &orig, &repl]);

    let paths = [
        "ok.txt",
        "partial.txt",
        "bigtext.txt",
        "bigbin.bin",
        "bom.txt",
        "replaced.txt",
        "same.txt",
        "new.txt",
        "ghost.txt",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    Fx {
        _dir: dir,
        repo,
        parent,
        commit,
        new_base,
        paths,
    }
}

fn entries(fx: &Fx) -> SupersedeEntries {
    SupersedeEntries::read(
        &fx.repo,
        &fx.commit,
        &fx.parent,
        &fx.new_base,
        &fx.paths,
        &CODES,
    )
    .unwrap()
}

fn check(
    fx: &Fx,
    e: &SupersedeEntries,
    blocked: &BTreeSet<String>,
    blobs: &mut SupersedeBlobs,
) -> SupersedeCheck {
    supersede_safe(&fx.repo, &fx.commit, e, &fx.paths, blocked, blobs)
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn preloaded_and_one_by_one_reach_the_same_verdicts() {
    let fx = fixture();
    let e = entries(&fx);
    for blocked in [set(&[]), set(&["ok.txt", "same.txt"])] {
        let alone = check(&fx, &e, &blocked, &mut SupersedeBlobs::default());
        let mut pre = SupersedeBlobs::preload(&fx.repo, &[(&e, &fx.paths)]);
        let preloaded = check(&fx, &e, &blocked, &mut pre);
        assert_eq!(preloaded, alone, "blocked = {blocked:?}");
    }
    // 前提：各种结论都出现了，比对不是在两份「全部能换」之间做
    let v = check(&fx, &e, &set(&[]), &mut SupersedeBlobs::default());
    assert_eq!(
        v.safe,
        set(&[
            "ok.txt",
            "bigbin.bin",
            "same.txt",
            "new.txt",
            "replaced.txt"
        ]),
        "{v:?}"
    );
    assert_eq!(
        v.refused,
        set(&["partial.txt", "bigtext.txt", "bom.txt", "ghost.txt"]),
        "{v:?}"
    );
}

/// 上面的等价测试里，预读要是悄悄失败（缓存为空），两边都走逐个读，测试照样绿（独立 review 第 1 条）。
/// 这里核对各种形态真的是从缓存里读的，读到的就是 `cat-file blob` 会读到的那一份。
#[test]
fn the_preload_really_serves_each_shape_from_the_cache() {
    let fx = fixture();
    let e = entries(&fx);
    let pre = SupersedeBlobs::preload(&fx.repo, &[(&e, &fx.paths)]);
    let at = |rev: &str, path: &str| git(&fx.repo, &["rev-parse", &format!("{rev}:{path}")]);
    let blob_of = |oid: &str| {
        app_lib::engine::git_cli::run_git_bytes(&fx.repo, &["cat-file", "blob", oid]).unwrap()
    };
    // replace ref：缓存按原 OID 存，内容是替换后的，与 `cat-file blob` 一样
    let replaced = at(&fx.new_base, "replaced.txt");
    assert_eq!(pre.cached(&replaced), Some(&b"R\nq\nadd\n"[..]));
    assert_eq!(
        pre.cached(&replaced).unwrap(),
        blob_of(&replaced).as_slice()
    );
    // 9 MB 的一组只读 SVN 那一份
    let big = at(&fx.new_base, "bigtext.txt");
    assert_eq!(pre.cached(&big).map(<[u8]>::len), Some(blob_of(&big).len()));
    assert!(pre.cached(&at(&fx.commit, "bigtext.txt")).is_none());
    assert!(pre.cached(&at(&fx.new_base, "bigbin.bin")).is_some());
    // UTF-16 的三份都读了
    for rev in [&fx.parent, &fx.commit, &fx.new_base] {
        assert!(pre.cached(&at(rev, "bom.txt")).is_some(), "{rev}");
    }
    // 新文件的合并基础：空 blob 同样经 `cat-file` 读
    let empty = run_git_stdin(&fx.repo, &["hash-object", "--stdin"], b"")
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(pre.cached(&empty), Some(&b""[..]));
    // 不存在的对象不进缓存
    assert!(pre.cached(&at(&fx.commit, "ghost.txt")).is_none());
}

#[test]
fn a_small_preload_limit_reaches_the_same_verdicts() {
    let fx = fixture();
    let e = entries(&fx);
    let alone = check(&fx, &e, &set(&[]), &mut SupersedeBlobs::default());
    for limit in [0, 10, 1024] {
        let mut pre = SupersedeBlobs::preload_within(&fx.repo, &[(&e, &fx.paths)], limit);
        assert_eq!(
            check(&fx, &e, &set(&[]), &mut pre),
            alone,
            "limit = {limit}"
        );
    }
}

#[test]
fn parse_batch_splits_by_request_order() {
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    let c = "c".repeat(40);
    let d = "d".repeat(40);
    // 0 字节、以 LF 结尾的内容、带 NUL 的二进制、不存在的对象、不是 blob 的对象
    let mut out = Vec::new();
    out.extend(format!("{a} blob 0\n\n").as_bytes());
    out.extend(format!("{b} blob 3\nx\n\n\n").as_bytes());
    out.extend(format!("{c} missing\n").as_bytes());
    out.extend(format!("{d} blob 2\n\0\x01\n").as_bytes());
    out.extend(format!("{a} tree 1\nt\n").as_bytes());
    let got = parse_batch(&out, &[&a, &b, &c, &d, &a]).unwrap();
    let want: BTreeMap<String, Vec<u8>> = [
        (a.clone(), Vec::new()),
        (b.clone(), b"x\n\n".to_vec()),
        (d.clone(), vec![0, 1]),
    ]
    .into_iter()
    .collect();
    assert_eq!(got, want);
}

#[test]
fn parse_batch_refuses_malformed_output() {
    let a = "a".repeat(40);
    for bad in [
        format!("{a} blob 5\nabc\n"),   // 内容不够长
        format!("{a} blob 1\nab"),      // 大小后面不是 LF
        format!("{a} blob x\na\n"),     // 大小不是整数
        format!("{a} blob 1\na\nmore"), // 多出了内容
        String::new(),                  // 少了对象
    ] {
        assert!(parse_batch(bad.as_bytes(), &[&a]).is_err(), "{bad:?}");
    }
}
