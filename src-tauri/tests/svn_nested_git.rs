#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 白名单里有嵌套 git 仓库（spec 2026-12-11-svn-nested-git-design）。
//!
//! 两类目录：
//! - `Code/Nested`：受 SVN 管，同时自己也是 git 仓库（修法 B）；
//! - `Code/Nested-wt*`（它的 worktree，`.git` 是文件）、`Code/Fresh`（没有提交的仓库）、
//!   `Code/Tmp/deep/repo`（`?` 目录深处的仓库）：SVN 不管（修法 A′）。
//!
//! git 遇到「索引里没有它下面的条目、里面又有 `.git`」的目录时只记一条子模块指针（160000），
//! 没有提交的仓库则让 `git add -A` 直接失败（git 2.51 实测）。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_baseline::TempIndex;
use app_lib::engine::svn_check_index::record_disk_tree;
use app_lib::engine::svn_config::read_config;
use app_lib::engine::svn_dirty::read_dirty;
use app_lib::engine::svn_follow::{follow_auto, AutoFollowOutcome};
use app_lib::engine::svn_health::Health;
use app_lib::engine::svn_init::{
    check_current_baseline, init_hybrid, rebuild_baseline, InitRequest,
};
use app_lib::engine::svn_nested::NestedGit;
use app_lib::engine::svn_scope::WScope;
use app_lib::engine::svn_sync_check::preview_sync_in;
use app_lib::engine::svn_sync_out_check::preview_sync_out;
use std::path::Path;
use svn_fixtures::{file_url, svn_cmd, SvnFixture};
use tempfile::TempDir;

const NESTED: &str = "Code/Nested";

fn git_in(dir: &Path, args: &[&str]) -> String {
    let mut full = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
    full.extend_from_slice(args);
    run_git(&dir.to_string_lossy(), &full)
        .unwrap_or_else(|e| panic!("git {args:?} @ {}: {}", dir.display(), e.message))
        .trim()
        .to_string()
}
fn git(fx: &SvnFixture, args: &[&str]) -> String {
    git_in(&fx.wc(), args)
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    let p = fx.wc().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

/// `Code/A.cs`、`Code/B.cs`、`Code/Nested/N.cs`、`Code/Nested/sub/M.cs` 在 r1；wc2 是同事。
/// `nested_first`：建库之前就把 `Code/Nested` 变成 git 仓库。
fn fixture(nested_first: bool) -> SvnFixture {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    let fx = SvnFixture { dir };
    std::process::Command::new("svnadmin")
        .current_dir(&root)
        .args(["create", "repo"])
        .status()
        .unwrap();
    let url = file_url(&root.join("repo"));
    svn_cmd(&root, &["checkout", &url, "wc1", "--non-interactive"]);
    write(&fx, "Code/A.cs", "a\n");
    write(&fx, "Code/B.cs", "b\n");
    write(&fx, "Code/Nested/N.cs", "n\n");
    write(&fx, "Code/Nested/sub/M.cs", "m\n");
    let wc = fx.wc();
    svn_cmd(&wc, &["add", "Code", "--non-interactive"]);
    svn_cmd(&wc, &["commit", "-m", "r1", "--non-interactive"]);
    svn_cmd(&wc, &["update", "--non-interactive"]);
    svn_cmd(&root, &["checkout", &url, "wc2", "--non-interactive"]);
    if nested_first {
        make_nested_repo(&fx);
    }
    init_hybrid(&InitRequest {
        repo_root: fx.wc_str(),
        whitelist: vec!["Code/".to_string()],
        extensions: vec![".cs".to_string()],
    })
    .unwrap_or_else(|e| panic!("建库失败 {}: {}", e.code, e.message));
    fx
}

/// `Code/Nested` 变成一个有提交的 git 仓库。
fn make_nested_repo(fx: &SvnFixture) {
    let d = fx.wc().join(NESTED);
    git_in(&d, &["init", "-q"]);
    git_in(&d, &["add", "-A"]);
    git_in(&d, &["commit", "-qm", "nested"]);
}

/// 现场的全套 SVN 不管的嵌套仓库：两个 worktree、一个没提交的仓库、一个藏在 `?` 目录深处的仓库。
fn add_unmanaged_repos(fx: &SvnFixture) {
    let d = fx.wc().join(NESTED);
    git_in(&d, &["worktree", "add", "-q", "../Nested-wt1"]);
    git_in(&d, &["worktree", "add", "-q", "../Nested-wt2"]);
    write(fx, "Code/Fresh/F.cs", "f\n");
    git_in(&fx.wc().join("Code/Fresh"), &["init", "-q"]);
    write(fx, "Code/Tmp/deep/repo/D.cs", "d\n");
    let deep = fx.wc().join("Code/Tmp/deep/repo");
    git_in(&deep, &["init", "-q"]);
    git_in(&deep, &["add", "-A"]);
    git_in(&deep, &["commit", "-qm", "deep"]);
}

fn colleague_commits(fx: &SvnFixture, rel: &str, content: &str) {
    let wc2 = fx.wc2();
    svn_cmd(&wc2, &["update", "--non-interactive"]);
    std::fs::write(wc2.join(rel), content).unwrap();
    svn_cmd(&wc2, &["commit", "-m", "colleague", "--non-interactive"]);
}

/// 基线树：没有子模块指针，嵌套仓库里受 SVN 管的文件都在，SVN 不管的都不在。
fn assert_base_is_files_only(fx: &SvnFixture) {
    let tree = git(fx, &["ls-tree", "-r", "svn/base"]);
    assert!(!tree.contains("160000"), "基线里有子模块指针：\n{tree}");
    for want in ["Code/Nested/N.cs", "Code/Nested/sub/M.cs", "Code/A.cs"] {
        assert!(tree.contains(want), "基线里缺 {want}：\n{tree}");
    }
    for bad in ["Nested-wt", "Code/Fresh", "Code/Tmp", "Code/Nested/New.cs"] {
        assert!(!tree.contains(bad), "SVN 不管的 {bad} 混进了基线：\n{tree}");
    }
}

#[test]
fn init_collects_the_files_of_a_nested_repo_svn_manages() {
    let fx = fixture(true);
    assert_base_is_files_only(&fx);
}

#[test]
fn a_nested_repo_svn_manages_without_any_commit_is_collected_too() {
    // 没有提交的嵌套仓库原来让 `git add -A` 直接失败；有了占位条目，git 把它当普通目录走进去
    let fx = fixture(false);
    git_in(&fx.wc().join(NESTED), &["init", "-q"]);
    write(&fx, "Code/Nested/N.cs", "n-local\n");
    rebuild_baseline(&fx.wc_str()).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    assert_base_is_files_only(&fx);
    assert_eq!(git(&fx, &["show", "svn/base:Code/Nested/N.cs"]), "n");
}

#[test]
fn auto_follow_passes_with_worktrees_and_a_changed_file_in_the_nested_repo() {
    let fx = fixture(false);
    make_nested_repo(&fx);
    add_unmanaged_repos(&fx);
    // 嵌套仓库里一个本地改过的文件（要换回服务器内容）和一个新文件（SVN 是 `?`）
    write(&fx, "Code/Nested/N.cs", "n-local\n");
    write(&fx, "Code/Nested/New.cs", "new\n");
    colleague_commits(&fx, "Code/B.cs", "b2\n");
    // 在 TortoiseSVN 里更新了同事的文件：基线落后于工作副本，要跟进
    svn_cmd(
        &fx.wc(),
        &["update", "--non-interactive", "--", "Code/B.cs"],
    );

    match follow_auto(&fx.wc_str(), "auto1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
    {
        AutoFollowOutcome::Done { .. } => {}
        other => panic!("应当自动跟进完成：{other:?}"),
    }
    assert_base_is_files_only(&fx);
    assert_eq!(git(&fx, &["show", "svn/base:Code/B.cs"]), "b2");
    assert_eq!(git(&fx, &["show", "svn/base:Code/Nested/N.cs"]), "n");
}

#[test]
fn the_field_shape_worktrees_and_a_changed_file_in_the_nested_repo_is_followed() {
    // 现场的形态：只有 worktree（都有提交，`git add -A` 不报错），嵌套仓库里一个本地改过的文件。
    // 改动前：从旧基线录时 worktree 被记成指针 → 纳入集合核对失败 → 退回空索引重录 → `Code/Nested`
    // 整个被记成指针 → 换回 N.cs 的服务器内容时撞上它，报「一个是文件、一个是目录」（改动前实测）。
    // 改动后从旧基线一次录成，不再走空索引回退；空索引那条路由重建基线的用例覆盖
    let fx = fixture(false);
    make_nested_repo(&fx);
    let d = fx.wc().join(NESTED);
    git_in(&d, &["worktree", "add", "-q", "../Nested-wt1"]);
    git_in(&d, &["worktree", "add", "-q", "../Nested-wt2"]);
    write(&fx, "Code/Nested/N.cs", "n-local\n");
    colleague_commits(&fx, "Code/B.cs", "b2\n");
    svn_cmd(
        &fx.wc(),
        &["update", "--non-interactive", "--", "Code/B.cs"],
    );

    match follow_auto(&fx.wc_str(), "auto1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
    {
        AutoFollowOutcome::Done { .. } => {}
        other => panic!("应当自动跟进完成：{other:?}"),
    }
    assert_base_is_files_only(&fx);
    assert_eq!(git(&fx, &["show", "svn/base:Code/Nested/N.cs"]), "n");
}

#[test]
fn rebuild_from_an_empty_index_passes_with_a_changed_file_in_the_nested_repo() {
    // 现场第二步的形态：从空索引起步、嵌套仓库里有要换回服务器内容的文件
    let fx = fixture(false);
    make_nested_repo(&fx);
    add_unmanaged_repos(&fx);
    write(&fx, "Code/Nested/N.cs", "n-local\n");
    write(&fx, "Code/Nested/New.cs", "new\n");

    rebuild_baseline(&fx.wc_str()).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    assert_base_is_files_only(&fx);
    assert_eq!(git(&fx, &["show", "svn/base:Code/Nested/N.cs"]), "n");
}

#[test]
fn update_and_deliver_previews_pass_with_nested_repos() {
    let fx = fixture(false);
    make_nested_repo(&fx);
    add_unmanaged_repos(&fx);

    // 交付要有提交过的改动（嵌套仓库里的文件也算），且服务器上没有更新的 revision。
    // SVN 不管的嵌套仓库在 `git status` 里是 `?? X/`，不能被当成「还没提交的改动」挡住交付
    write(&fx, "Code/Nested/N.cs", "n2\n");
    git(&fx, &["add", "--", "Code/Nested/N.cs"]);
    git(&fx, &["commit", "-qm", "work"]);
    let p = preview_sync_out(&fx.wc_str())
        .unwrap_or_else(|e| panic!("交付预检 {}: {}", e.code, e.message));
    assert!(
        p.changes.iter().any(|c| c.path == "Code/Nested/N.cs"),
        "{:?}",
        p.changes
    );

    // 嵌套仓库里真没提交的改动照样挡住交付
    write(&fx, "Code/Nested/N.cs", "n3\n");
    let err = preview_sync_out(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_out_dirty", "{}", err.message);
    assert!(err.message.contains("Code/Nested/N.cs"), "{}", err.message);
    assert!(!err.message.contains("Nested-wt"), "{}", err.message);
    git(&fx, &["checkout", "--", "Code/Nested/N.cs"]);

    colleague_commits(&fx, "Code/B.cs", "b2\n");
    preview_sync_in(&fx.wc_str()).unwrap_or_else(|e| panic!("更新预检 {}: {}", e.code, e.message));
}

#[test]
fn manual_check_is_not_fooled_by_nested_repos() {
    let fx = fixture(false);
    make_nested_repo(&fx);
    add_unmanaged_repos(&fx);
    // 跑两遍：第二遍走体检自己的缓存索引
    for round in 1..=2 {
        match check_current_baseline(&fx.wc_str())
            .unwrap_or_else(|e| panic!("第 {round} 遍 {}: {}", e.code, e.message))
        {
            Health::Verified { .. } => {}
            other => panic!("第 {round} 遍应当通过：{other:?}"),
        }
    }
    // 第三遍直接录：必须真的用上了缓存（`reuse` 出错只记一行日志就回退，不断言就测不到它），
    // 录出的树与基线相同（磁盘干净，嵌套仓库里的文件都在、SVN 不管的都不在）
    let wc = fx.wc_str();
    let dirty = read_dirty(&wc, &["Code".to_string()]).unwrap();
    let nested = NestedGit::from_dirty(&wc, &dirty);
    assert!(!nested.unmanaged().is_empty() && !nested.managed().is_empty());
    let scope = WScope::for_repo(&wc, &read_config(&wc).unwrap()).unwrap();
    let d = record_disk_tree(&wc, &scope, &nested)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    assert!(d.reused, "第三遍应当用上体检缓存");
    assert_eq!(d.tree, git(&fx, &["rev-parse", "svn/base^{tree}"]));
}

#[test]
fn a_directory_deleted_on_the_server_but_kept_locally_is_followed_from_the_old_base() {
    // 独立 review 第 1 条：同事删了 `Code/Old`，本地目录里还有未版本控制的文件，update 之后它是 `?`。
    // 排除它时 `add -A` 也不会摘旧基线里 `Code/Old/O.cs` 那一条，要先摘掉
    let fx = fixture(false);
    make_nested_repo(&fx);
    write(&fx, "Code/Old/O.cs", "o\n");
    svn_cmd(&fx.wc(), &["add", "Code/Old", "--non-interactive"]);
    svn_cmd(&fx.wc(), &["commit", "-m", "old", "--non-interactive"]);
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    rebuild_baseline(&fx.wc_str()).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    assert!(git(&fx, &["ls-tree", "-r", "--name-only", "svn/base"]).contains("Code/Old/O.cs"));

    let wc2 = fx.wc2();
    svn_cmd(&wc2, &["update", "--non-interactive"]);
    svn_cmd(&wc2, &["delete", "Code/Old", "--non-interactive"]);
    svn_cmd(&wc2, &["commit", "-m", "rm old", "--non-interactive"]);
    write(&fx, "Code/Old/keep.tmp", "local\n");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    assert!(fx.wc().join("Code/Old/keep.tmp").is_file());
    assert!(!fx.wc().join("Code/Old/O.cs").exists());

    match follow_auto(&fx.wc_str(), "auto1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
    {
        AutoFollowOutcome::Done { .. } => {}
        other => panic!("应当自动跟进完成：{other:?}"),
    }
    let tree = git(&fx, &["ls-tree", "-r", "--name-only", "svn/base"]);
    assert!(!tree.contains("Code/Old"), "{tree}");
}

#[test]
fn entries_already_in_the_index_under_an_unmanaged_directory_are_dropped() {
    // 上一条的最小形态，直接钉在临时索引上：从旧基线起步时它们已经在索引里，排除不会摘
    let fx = fixture(false);
    let wc = fx.wc_str();
    write(&fx, "Code/Old/O.cs", "o\n");
    let idx = TempIndex::empty(&wc).unwrap();
    idx.add_all(&wc, &["Code/".to_string()]).unwrap();
    assert!(idx.ls_files(&wc).unwrap().contains("Code/Old/O.cs"));
    std::fs::remove_file(fx.wc().join("Code/Old/O.cs")).unwrap();
    write(&fx, "Code/Old/keep.tmp", "local\n");
    let dirty = read_dirty(&wc, &["Code".to_string()]).unwrap();
    let nested = NestedGit::from_dirty(&wc, &dirty);
    assert_eq!(nested.unmanaged(), ["Code/Old"]);

    idx.add_all_nested(&wc, &["Code/".to_string()], &nested)
        .unwrap();
    let files = idx.ls_files(&wc).unwrap();
    assert!(
        !files.iter().any(|f| f.starts_with("Code/Old")),
        "{files:?}"
    );
    assert!(files.contains("Code/A.cs"));
}

#[test]
fn many_unmanaged_directories_do_not_overflow_the_command_line() {
    // 每个目录名约 100 字符，400 个排除项的 pathspec 超过 Windows 命令行约 32K 字符的上限
    let fx = fixture(false);
    make_nested_repo(&fx);
    add_unmanaged_repos(&fx);
    let pad = "x".repeat(90);
    for i in 0..400 {
        write(&fx, &format!("Code/{pad}{i:04}/G.cs"), "g\n");
    }
    rebuild_baseline(&fx.wc_str()).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    assert_base_is_files_only(&fx);
}
