#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 手动体检对 `S`（本地改过的 W-file）逐文件核对（第 78 号 issue 第 3 条）。
//!
//! 原来这批路径只「如实报出覆盖不到」：判据比的是磁盘与服务器，而它们的磁盘内容就是用户改过的。
//! 现在对其中 BASE revision 与基线记账一致的文件，拿 `svn cat -r BASE` 录成 blob、与基线树里的
//! blob 比——这就是录制时写进基线的那条路径（R2b），对得上即证明基线在这个文件上没撒谎。
//!
//! # 成对存在
//!
//! - 「有牙齿」：本地改过的文件在基线里是错的 blob，必须报 `Lying`。只有这一半，一个
//!   「`S` 里的一律判撒谎」的实现照样全绿。
//! - 「不误报」：基线正确时这些文件不再出现在 `unverified` 里，也不能报 `Lying`；BASE 已经
//!   越过基线的文件仍要如实报为未覆盖。只有这一半，「什么都不验、直接清空 `unverified`」也全绿。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::svn_health::Health;
use app_lib::engine::svn_init::{check_current_baseline, init_hybrid, InitRequest};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use svn_fixtures::{file_url, svn_cmd, svn_repo_for_health, svn_repo_with_native_eol, SvnFixture};

fn req(fx: &SvnFixture) -> InitRequest {
    InitRequest {
        repo_root: fx.wc_str(),
        whitelist: vec!["Code/".to_string()],
        extensions: vec![".cs".to_string()],
    }
}

fn git(wc: &Path, args: &[&str], idx: Option<&Path>, stdin: Option<&[u8]>) -> String {
    use std::io::Write;
    let mut c = Command::new("git");
    c.current_dir(wc).args(args);
    if let Some(p) = idx {
        c.env("GIT_INDEX_FILE", p);
    }
    c.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().expect("git not found");
    if let Some(bytes) = stdin {
        child.stdin.take().unwrap().write_all(bytes).unwrap();
    } else {
        drop(child.stdin.take());
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 用裸 git 管道命令把 `svn/base` 上 `path` 的 blob 换成 `bytes`，**记账原样保留**——
/// 造「基线自称 r1、这个文件录的却不是 r1 的内容」。故意不调用被测代码。
fn forge_baseline_blob(wc: &Path, path: &str, bytes: &[u8]) {
    let idx = wc.join(".git/forge.index");
    let _ = std::fs::remove_file(&idx);
    let old = git(wc, &["rev-parse", "refs/heads/svn/base"], None, None);
    git(wc, &["read-tree", &old], Some(&idx), None);
    let oid = git(wc, &["hash-object", "-w", "--stdin"], None, Some(bytes));
    let info = format!("100644,{oid},{path}");
    git(
        wc,
        &["update-index", "--cacheinfo", &info],
        Some(&idx),
        None,
    );
    let tree = git(wc, &["write-tree"], Some(&idx), None);
    let _ = std::fs::remove_file(&idx);
    let msg = git(wc, &["log", "-1", "--format=%B", &old], None, None);
    let new = git(
        wc,
        &["commit-tree", &tree, "-p", &old, "-m", &format!("{msg}\n")],
        None,
        None,
    );
    git(
        wc,
        &["update-ref", "refs/heads/svn/base", &new, &old],
        None,
        None,
    );
}

/// 本地改过的三种形态：内容改了、`svn delete`、从磁盘上直接删掉（`missing`）。
/// 三种在录制时都走 TakeBase（`svn cat -r BASE`），体检就都能核对。
#[derive(Debug, Clone, Copy)]
enum Shape {
    Modified,
    SvnDeleted,
    Missing,
}

const SHAPES: [Shape; 3] = [Shape::Modified, Shape::SvnDeleted, Shape::Missing];

/// 对 `path` 摆出 `shape`。
fn make_dirty(wc: &Path, path: &str, shape: Shape) {
    match shape {
        Shape::Modified => std::fs::write(wc.join(path), "LOCAL EDIT\n").unwrap(),
        Shape::SvnDeleted => svn_cmd(wc, &["delete", path, "--non-interactive"]),
        Shape::Missing => std::fs::remove_file(wc.join(path)).unwrap(),
    }
}

// ---------------------------------------------------------------------------
// 有牙齿
// ---------------------------------------------------------------------------

#[test]
fn a_wrong_blob_under_a_locally_changed_file_is_caught() {
    // 原来这条路径上的结论是 `Verified { unverified: [这个文件] }`：基线错了，体检却只说
    // 「这个文件没验到」，用户没有理由去重建。
    for shape in SHAPES {
        let fx = svn_repo_for_health();
        init_hybrid(&req(&fx)).unwrap();
        let wc = fx.wc();
        forge_baseline_blob(&wc, "Code/Deep/D.cs", b"NOT WHAT THE SERVER HAS\n");
        make_dirty(&wc, "Code/Deep/D.cs", shape);

        match check_current_baseline(&fx.wc_str()).unwrap() {
            Health::Lying { files } => assert!(
                files.contains(&"Code/Deep/D.cs".to_string()),
                "{shape:?}：必须指名是哪个文件。实际：{files:?}"
            ),
            other => {
                panic!("{shape:?}：基线在本地改过的文件上录错了，必须报 Lying。实际：{other:?}")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 不误报，且覆盖面如实
// ---------------------------------------------------------------------------

#[test]
fn a_correct_baseline_under_local_changes_is_verified_and_those_files_count_as_covered() {
    for shape in SHAPES {
        let fx = svn_repo_for_health();
        init_hybrid(&req(&fx)).unwrap();
        let wc = fx.wc();
        std::fs::write(wc.join("Code/A.cs"), "LOCAL EDIT\n").unwrap();
        make_dirty(&wc, "Code/Deep/D.cs", shape);
        // 服务器上没有的两种：核对无从谈起，仍要报出去
        std::fs::write(wc.join("Code/Untracked.cs"), "new\n").unwrap();
        std::fs::write(wc.join("Code/Added.cs"), "added\n").unwrap();
        svn_cmd(&wc, &["add", "Code/Added.cs", "--non-interactive"]);

        match check_current_baseline(&fx.wc_str()).unwrap() {
            Health::Verified { unverified, .. } => {
                let got: BTreeSet<String> = unverified.into_iter().collect();
                let want: BTreeSet<String> = ["Code/Added.cs", "Code/Untracked.cs"]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                assert_eq!(
                    got, want,
                    "{shape:?}：核对过的文件不该再报未覆盖，服务器上没有的必须还在"
                );
            }
            other => panic!("{shape:?}：基线是对的，应当 Verified。实际：{other:?}"),
        }
        assert_eq!(
            std::fs::read_to_string(wc.join("Code/A.cs")).unwrap(),
            "LOCAL EDIT\n",
            "体检是只读的"
        );
    }
}

#[test]
fn a_file_whose_base_moved_past_the_baseline_stays_disclosed() {
    // 只对这一个文件跑过 `svn update`：它的 BASE 是 r2，基线记的是 r1。`svn cat -r BASE`
    // 取到的是 r2 的内容，拿它比 r1 的 blob 会冤枉一份正确的基线——只能报未覆盖。
    let fx = svn_repo_for_health();
    init_hybrid(&req(&fx)).unwrap();
    let url = file_url(&fx.repo());
    svn_cmd(fx.path(), &["checkout", &url, "wc2", "--non-interactive"]);
    let wc2 = fx.path().join("wc2");
    std::fs::write(wc2.join("Code/A.cs"), "v2\n").unwrap();
    svn_cmd(&wc2, &["commit", "-m", "r2", "--non-interactive"]);

    let wc = fx.wc();
    svn_cmd(&wc, &["update", "Code/A.cs", "--non-interactive"]);
    std::fs::write(wc.join("Code/A.cs"), "LOCAL EDIT\n").unwrap();

    match check_current_baseline(&fx.wc_str()).unwrap() {
        Health::Verified { unverified, .. } => assert!(
            unverified.contains(&"Code/A.cs".to_string()),
            "BASE 与基线记账不一致的文件没法核对，必须报未覆盖：{unverified:?}"
        ),
        other => panic!("基线本身没错，不能报撒谎。实际：{other:?}"),
    }
}

#[test]
fn locally_edited_files_whose_recorded_bytes_match_svn_cat_are_verified() {
    // 三种行尾形态，录制时磁盘字节都**等于** `svn cat` 的输出（刚 checkout 下来）：
    //
    // - `Nat.cs`：`svn:eol-style=native`，磁盘与 `svn cat` 都是 CRLF
    // - `Plain.cs`：没有 eol-style，LF
    // - `Crlf.cs`：没有 eol-style，服务器上存的就是 CRLF
    //
    // 录制时字节**不等于** `svn cat`、svn 却说干净的形态（行尾被编辑器改过、关键字没展开）
    // 在下面几条单独测。
    //
    // ⚠️ 它**测不出**「两边是否都经 `hash-object --path`」：混合仓库建库时写了 `* -text`
    // （`svn_attributes::EOL_RULE`），行尾转换整个关掉，过滤与否字节都一样（本 PR 决策日志）。
    let fx = svn_repo_with_native_eol();
    let wc = fx.wc();
    std::fs::write(wc.join("Code/Crlf.cs"), "c1\r\nc2\r\n").unwrap();
    svn_cmd(&wc, &["add", "Code/Crlf.cs", "--non-interactive"]);
    svn_cmd(&wc, &["commit", "-m", "r2", "--non-interactive"]);
    svn_cmd(&wc, &["update", "--non-interactive"]);
    init_hybrid(&req(&fx)).unwrap();
    std::fs::write(wc.join("Code/Nat.cs"), "LOCAL\r\n").unwrap();
    std::fs::write(wc.join("Code/Plain.cs"), "LOCAL\n").unwrap();
    std::fs::write(wc.join("Code/Crlf.cs"), "LOCAL\r\n").unwrap();

    match check_current_baseline(&fx.wc_str()).unwrap() {
        Health::Verified { unverified, .. } => assert!(
            unverified.is_empty(),
            "三个文件都该被核对过：{unverified:?}"
        ),
        other => panic!("基线是对的，应当 Verified。实际：{other:?}"),
    }
}

/// `svn status` 里有没有这个路径（有即不干净）。
fn svn_says_clean(wc: &Path, path: &str) -> bool {
    let out = Command::new("svn")
        .current_dir(wc)
        .args(["status", "--", path])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).trim().is_empty()
}

#[test]
fn a_native_eol_file_recorded_with_lf_on_disk_is_not_accused_after_an_edit() {
    // 独立 review H1。编辑器把 `svn:eol-style=native` 的文件存成了 LF：svn 比较前先把行尾
    // 归一，照样报干净；`git add` 录下的是 LF；`svn cat -r BASE` 给的却是 CRLF。之后用户正常
    // 改这个文件，它进了 `S`，两边一比对不上——基线明明是对的。
    let fx = svn_repo_with_native_eol();
    let wc = fx.wc();
    std::fs::write(wc.join("Code/Nat.cs"), "n1\n").unwrap();
    assert!(
        svn_says_clean(&wc, "Code/Nat.cs"),
        "前提：行尾不同 svn 仍说干净"
    );
    init_hybrid(&req(&fx)).unwrap();
    std::fs::write(wc.join("Code/Nat.cs"), "LOCAL\r\n").unwrap();

    match check_current_baseline(&fx.wc_str()).unwrap() {
        Health::Verified { unverified, .. } => assert!(
            !unverified.contains(&"Code/Nat.cs".to_string()),
            "行尾归一之后内容相同，应当算核对过：{unverified:?}"
        ),
        other => panic!("基线只差行尾，不能报撒谎。实际：{other:?}"),
    }
}

#[test]
fn a_native_eol_file_with_wrong_content_is_still_caught() {
    // 上一条的另一半：行尾归一不能把内容不同也放过去
    let fx = svn_repo_with_native_eol();
    init_hybrid(&req(&fx)).unwrap();
    let wc = fx.wc();
    forge_baseline_blob(&wc, "Code/Nat.cs", b"NOT WHAT THE SERVER HAS\n");
    std::fs::write(wc.join("Code/Nat.cs"), "LOCAL\r\n").unwrap();

    match check_current_baseline(&fx.wc_str()).unwrap() {
        Health::Lying { files } => assert!(
            files.contains(&"Code/Nat.cs".to_string()),
            "实际：{files:?}"
        ),
        other => panic!("内容就是不同，必须报 Lying。实际：{other:?}"),
    }
}

#[test]
fn a_keyword_file_recorded_unexpanded_is_not_accused_after_an_edit() {
    // 独立 review H1 的第二种形态：`svn:keywords` 的文件磁盘上是没展开的 `$Id$`，svn 说干净，
    // `svn cat` 给的是展开后的。这种只能报未覆盖，不能报撒谎。
    let fx = svn_repo_with_native_eol();
    let wc = fx.wc();
    std::fs::write(wc.join("Code/K.cs"), "// $Id$\n").unwrap();
    svn_cmd(&wc, &["add", "Code/K.cs", "--non-interactive"]);
    svn_cmd(
        &wc,
        &[
            "propset",
            "svn:keywords",
            "Id",
            "Code/K.cs",
            "--non-interactive",
        ],
    );
    svn_cmd(&wc, &["commit", "-m", "r2", "--non-interactive"]);
    svn_cmd(&wc, &["update", "--non-interactive"]);
    std::fs::write(wc.join("Code/K.cs"), "// $Id$\n").unwrap();
    assert!(
        svn_says_clean(&wc, "Code/K.cs"),
        "前提：关键字没展开 svn 仍说干净"
    );
    init_hybrid(&req(&fx)).unwrap();
    std::fs::write(wc.join("Code/K.cs"), "// LOCAL\n").unwrap();

    match check_current_baseline(&fx.wc_str()).unwrap() {
        Health::Verified { unverified, .. } => assert!(
            unverified.contains(&"Code/K.cs".to_string()),
            "关键字展开说不清，只能报未覆盖，不能算核对过：{unverified:?}"
        ),
        other => panic!("基线只差关键字展开，不能报撒谎。实际：{other:?}"),
    }
}

#[test]
fn a_locally_changed_file_missing_from_the_baseline_tree_is_caught() {
    // 独立 review L4：服务器在这个 revision 上有它（pristine 取得到、BASE 与记账一致），
    // 基线树里却没有。改过的路径被前两份证据整批滤掉，只有这条核对看得见。
    let fx = svn_repo_for_health();
    init_hybrid(&req(&fx)).unwrap();
    let wc = fx.wc();
    let idx = wc.join(".git/forge.index");
    let _ = std::fs::remove_file(&idx);
    let old = git(&wc, &["rev-parse", "refs/heads/svn/base"], None, None);
    git(&wc, &["read-tree", &old], Some(&idx), None);
    git(
        &wc,
        &["update-index", "--force-remove", "Code/Deep/D.cs"],
        Some(&idx),
        None,
    );
    let tree = git(&wc, &["write-tree"], Some(&idx), None);
    let _ = std::fs::remove_file(&idx);
    let msg = git(&wc, &["log", "-1", "--format=%B", &old], None, None);
    let new = git(
        &wc,
        &["commit-tree", &tree, "-p", &old, "-m", &format!("{msg}\n")],
        None,
        None,
    );
    git(
        &wc,
        &["update-ref", "refs/heads/svn/base", &new, &old],
        None,
        None,
    );
    std::fs::write(wc.join("Code/Deep/D.cs"), "LOCAL EDIT\n").unwrap();

    match check_current_baseline(&fx.wc_str()).unwrap() {
        Health::Lying { files } => assert!(
            files.contains(&"Code/Deep/D.cs".to_string()),
            "实际：{files:?}"
        ),
        other => panic!("基线漏了服务器上有的文件，必须报 Lying。实际：{other:?}"),
    }
}
