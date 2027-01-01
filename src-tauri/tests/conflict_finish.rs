#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 第 51 条：二进制冲突取一边（`resolve_take_side`），以及 merge / rebase / cherry-pick / revert
//! 停下之后的 Continue / Abort（`continue_operation` / `abort_operation`）。
//!
//! 每条都在临时 fixture 仓库里跑真实的 git（AGENTS.md 总规则）。
use app_lib::engine::conflicts::{self, Side};
use app_lib::engine::operation::{
    abort_operation, abort_plan, abort_planned, continue_operation, ContinueOutcome,
};
use app_lib::engine::repo;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn git_out(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git not found")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_out(dir, args);
    assert!(
        out.status.success(),
        "git {args:?} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn p(dir: &Path) -> &str {
    dir.to_str().unwrap()
}

/// 本机全局配置（editor、hooksPath、merge.*）不能混进来。
fn isolate_git_config() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let empty = Path::new(env!("CARGO_TARGET_TMPDIR")).join("empty-global-gitconfig-finish");
        fs::write(&empty, b"").unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &empty);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        // 开发机的 shell（例如 Claude Code）可能自带 GIT_EDITOR=true，会盖过下面 fixture 里的
        // `core.editor false`，让「收尾不起编辑器」那几条测试失去意义
        for k in ["GIT_EDITOR", "VISUAL", "EDITOR", "GIT_SEQUENCE_EDITOR"] {
            std::env::remove_var(k);
        }
    });
}

fn init(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "t@t.com"]);
    git(dir, &["config", "user.name", "T"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    // 会失败的编辑器：收尾命令要是真去起编辑器，这里就会失败而不是挂住
    git(dir, &["config", "core.editor", "false"]);
}

fn repo_dir() -> TempDir {
    isolate_git_config();
    let dir = TempDir::new().unwrap();
    init(dir.path());
    dir
}

fn write(dir: &Path, rel: &str, content: &[u8]) {
    let abs = dir.join(rel);
    fs::create_dir_all(abs.parent().unwrap()).unwrap();
    fs::write(abs, content).unwrap();
}

fn commit_all(dir: &Path, msg: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

fn head(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"])
}

fn unmerged(dir: &Path) -> String {
    git(dir, &["ls-files", "-u"])
}

fn state(dir: &Path) -> &'static str {
    repo::state(p(dir)).unwrap()
}

const BASE: &[u8] = b"PNG\0base";
const MAIN: &[u8] = b"PNG\0main";
const FEAT: &[u8] = b"PNG\0feat";

/// base → feat 改 → 当前分支改。`file` 三边内容各不相同，带 NUL，git 当二进制。
/// 当前分支不一定叫 main：linked worktree 里是另一个分支。返回当前分支名。
fn diverge(dir: &Path, file: &str, base: &[u8], ours: &[u8], theirs: &[u8]) -> String {
    let home = git(dir, &["symbolic-ref", "--short", "HEAD"]);
    write(dir, file, base);
    commit_all(dir, "base");
    git(dir, &["checkout", "-q", "-b", "feat"]);
    write(dir, file, theirs);
    commit_all(dir, "feat");
    git(dir, &["checkout", "-q", &home]);
    write(dir, file, ours);
    commit_all(dir, "main");
    home
}

/// 在当前分支上 merge feat，停在二进制冲突上。
fn binary_merge_conflict(dir: &Path, file: &str) {
    diverge(dir, file, BASE, MAIN, FEAT);
    assert!(!git_out(dir, &["merge", "feat"]).status.success());
    assert_eq!(state(dir), "merge");
}

/// 把 feat rebase 到当前分支上，停在二进制冲突上。返回 rebase 之前 feat 的 OID。
fn binary_rebase_conflict(dir: &Path, file: &str) -> String {
    diverge(dir, file, BASE, MAIN, FEAT);
    git(dir, &["checkout", "-q", "feat"]);
    let before = head(dir);
    assert!(!git_out(dir, &["rebase", "main"]).status.success());
    assert_eq!(state(dir), "rebase");
    before
}

fn stage0(dir: &Path, file: &str) -> Vec<u8> {
    let out = git_out(dir, &["--literal-pathspecs", "show", &format!(":0:{file}")]);
    assert!(out.status.success(), "{file} 没有 stage 0");
    out.stdout
}

// ---------- 取一边 ----------

#[test]
fn merge_take_theirs_writes_and_stages_their_version() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Theirs, false).unwrap();
    assert_eq!(unmerged(dir.path()), "");
    assert_eq!(fs::read(dir.path().join("img.bin")).unwrap(), FEAT);
    assert_eq!(stage0(dir.path(), "img.bin"), FEAT);
}

#[test]
fn merge_take_ours_writes_and_stages_our_version() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    // 工作区先被手动换过：没确认就拒绝，确认之后拿 ours 覆盖它
    write(dir.path(), "img.bin", b"PNG\0hand edited");
    let err =
        conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Ours, false).unwrap_err();
    assert_eq!(err.code, "take_side_overwrite");
    assert_eq!(
        fs::read(dir.path().join("img.bin")).unwrap(),
        b"PNG\0hand edited"
    );
    assert_ne!(unmerged(dir.path()), "");
    conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Ours, true).unwrap();
    assert_eq!(unmerged(dir.path()), "");
    assert_eq!(fs::read(dir.path().join("img.bin")).unwrap(), MAIN);
    assert_eq!(stage0(dir.path(), "img.bin"), MAIN);
}

/// 工作区文件被删掉了：没有东西会被覆盖，不用确认。
#[test]
fn take_side_with_missing_workdir_file_needs_no_confirm() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    fs::remove_file(dir.path().join("img.bin")).unwrap();
    conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Theirs, false).unwrap();
    assert_eq!(fs::read(dir.path().join("img.bin")).unwrap(), FEAT);
}

/// 工作区里这个路径被换成了目录：`checkout` 会连同里面未跟踪的文件一起删掉，必须拒绝。
/// 确认过覆盖也一样：确认框说的是「覆盖文件」，不是「删掉一个目录」。
#[test]
fn take_side_refuses_directory_in_workdir() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    fs::remove_file(dir.path().join("img.bin")).unwrap();
    write(dir.path(), "img.bin/keep.txt", b"untracked\n");
    for overwrite in [false, true] {
        let err = conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Theirs, overwrite)
            .unwrap_err();
        assert_eq!(err.code, "take_side_not_regular");
    }
    assert_eq!(
        fs::read(dir.path().join("img.bin/keep.txt")).unwrap(),
        b"untracked\n"
    );
    assert_ne!(unmerged(dir.path()), "");
}

/// rebase 里 stage 2（ours）是上游、也就是 HEAD；stage 3（theirs）是正在重放的提交。
/// 后端只认 stage，不翻转；文案按 repo_state 区分由前端负责。
#[test]
fn rebase_ours_is_upstream_theirs_is_replayed_commit() {
    let dir = repo_dir();
    binary_rebase_conflict(dir.path(), "img.bin");
    conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Ours, false).unwrap();
    assert_eq!(fs::read(dir.path().join("img.bin")).unwrap(), MAIN);

    let dir = repo_dir();
    binary_rebase_conflict(dir.path(), "img.bin");
    conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Theirs, false).unwrap();
    assert_eq!(fs::read(dir.path().join("img.bin")).unwrap(), FEAT);
    assert_eq!(unmerged(dir.path()), "");
}

#[test]
fn take_side_empty_path_rejected() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    for side in [Side::Ours, Side::Theirs] {
        let err = conflicts::resolve_take_side(p(dir.path()), "", side, false).unwrap_err();
        assert_eq!(err.code, "empty_path");
    }
    assert_ne!(unmerged(dir.path()), "", "什么都不能动");
}

#[test]
fn take_side_escaping_path_rejected() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    for bad in ["../img.bin", "C:/img.bin", "/img.bin"] {
        assert!(conflicts::resolve_take_side(p(dir.path()), bad, Side::Theirs, false).is_err());
    }
    assert_ne!(unmerged(dir.path()), "");
}

/// 已经在外面解决掉了：不再执行，工作区不能被覆盖。
#[test]
fn take_side_on_resolved_file_rejected() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    write(dir.path(), "img.bin", b"PNG\0mine");
    git(dir.path(), &["add", "img.bin"]);
    let err =
        conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Theirs, false).unwrap_err();
    assert_eq!(err.code, "conflict_state_changed");
    assert_eq!(fs::read(dir.path().join("img.bin")).unwrap(), b"PNG\0mine");
}

/// 一边删一边改没有另一边可取，走 `resolve_delete_modify`。
#[test]
fn take_side_on_delete_modify_rejected() {
    let dir = repo_dir();
    write(dir.path(), "d.bin", BASE);
    commit_all(dir.path(), "base");
    git(dir.path(), &["checkout", "-q", "-b", "feat"]);
    git(dir.path(), &["rm", "-q", "d.bin"]);
    git(dir.path(), &["commit", "-q", "-m", "del"]);
    git(dir.path(), &["checkout", "-q", "main"]);
    write(dir.path(), "d.bin", MAIN);
    commit_all(dir.path(), "mod");
    assert!(!git_out(dir.path(), &["merge", "feat"]).status.success());
    for side in [Side::Ours, Side::Theirs] {
        let err = conflicts::resolve_take_side(p(dir.path()), "d.bin", side, false).unwrap_err();
        assert_eq!(err.code, "conflict_state_changed");
    }
    assert_ne!(unmerged(dir.path()), "");
}

/// `f[1].bin` 按 pathspec 模式会匹配到 `f1.bin`：旁边那个文件的未暂存改动不能被覆盖或暂存。
#[test]
fn take_side_literal_pathspec_spares_lookalike() {
    let dir = repo_dir();
    write(dir.path(), "f1.bin", b"one\n");
    commit_all(dir.path(), "seed");
    binary_merge_conflict(dir.path(), "f[1].bin");
    write(dir.path(), "f1.bin", b"one modified\n");
    conflicts::resolve_take_side(p(dir.path()), "f[1].bin", Side::Theirs, false).unwrap();
    assert_eq!(
        fs::read(dir.path().join("f1.bin")).unwrap(),
        b"one modified\n"
    );
    assert_eq!(
        git(dir.path(), &["status", "--short", "--", ":(literal)f1.bin"]),
        "M f1.bin"
    );
    assert_eq!(unmerged(dir.path()), "");
}

#[test]
fn take_side_chinese_dash_path() {
    let dir = repo_dir();
    let file = "目录 a/-x [1].bin";
    binary_merge_conflict(dir.path(), file);
    conflicts::resolve_take_side(p(dir.path()), file, Side::Theirs, false).unwrap();
    assert_eq!(unmerged(dir.path()), "");
    assert_eq!(fs::read(dir.path().join(file)).unwrap(), FEAT);
}

#[test]
fn take_side_refused_while_sync_lock_held() {
    let dir = repo_dir();
    binary_merge_conflict(dir.path(), "img.bin");
    let _lock = app_lib::engine::svn_lock::acquire(p(dir.path()), "test-op").unwrap();
    let err =
        conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Theirs, false).unwrap_err();
    assert_eq!(err.code, "sync_in_progress");
    assert_ne!(unmerged(dir.path()), "");
}

fn linked_worktree(dir: &Path) -> (TempDir, std::path::PathBuf) {
    write(dir, "seed.txt", b"seed\n");
    commit_all(dir, "seed");
    let parent = TempDir::new().unwrap();
    let wt = parent.path().join("wt dir");
    git(
        dir,
        &["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()],
    );
    (parent, wt)
}

#[test]
fn take_side_in_linked_worktree() {
    let dir = repo_dir();
    let (_keep, wt) = linked_worktree(dir.path());
    binary_merge_conflict(&wt, "img.bin");
    conflicts::resolve_take_side(p(&wt), "img.bin", Side::Theirs, false).unwrap();
    assert_eq!(unmerged(&wt), "");
    assert_eq!(fs::read(wt.join("img.bin")).unwrap(), FEAT);
}

// ---------- Continue ----------

/// 文本冲突，两边都改了第一行。
fn text_diverge(dir: &Path) -> String {
    diverge(dir, "a.txt", b"base\n", b"main\n", b"feat\n")
}

#[test]
fn merge_continue_refused_while_conflicts_remain() {
    let dir = repo_dir();
    text_diverge(dir.path());
    assert!(!git_out(dir.path(), &["merge", "feat"]).status.success());
    let before = head(dir.path());
    let err = continue_operation(p(dir.path()), "merge").unwrap_err();
    assert_eq!(err.code, "unresolved_conflicts");
    assert_eq!(state(dir.path()), "merge");
    assert_eq!(head(dir.path()), before);
}

#[test]
fn merge_continue_commits_without_editor() {
    let dir = repo_dir();
    text_diverge(dir.path());
    assert!(!git_out(dir.path(), &["merge", "feat"]).status.success());
    let main_before = head(dir.path());
    let feat = git(dir.path(), &["rev-parse", "feat"]);
    // 解成与 HEAD 相同：合并提交仍然要记下来（第 74 条）
    write(dir.path(), "a.txt", b"main\n");
    git(dir.path(), &["add", "a.txt"]);
    assert_eq!(
        continue_operation(p(dir.path()), "merge").unwrap(),
        ContinueOutcome::Done
    );
    assert_eq!(state(dir.path()), "normal");
    assert_eq!(
        git(dir.path(), &["log", "-1", "--format=%P"]),
        format!("{main_before} {feat}")
    );
}

#[test]
fn rebase_continue_finishes_without_editor() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    assert!(!git_out(dir.path(), &["rebase", "main"]).status.success());
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    assert_eq!(
        continue_operation(p(dir.path()), "rebase").unwrap(),
        ContinueOutcome::Done
    );
    assert_eq!(state(dir.path()), "normal");
    assert_eq!(
        git(dir.path(), &["symbolic-ref", "--short", "HEAD"]),
        "feat"
    );
    assert_eq!(
        git(dir.path(), &["rev-parse", "HEAD~1"]),
        git(dir.path(), &["rev-parse", "main"])
    );
    assert_eq!(git(dir.path(), &["log", "-1", "--format=%s"]), "feat");
}

/// 冲突解成与上游完全相同：git 实测的行为固化在这里（见决策日志 T2「计划没写的坑」）。
#[test]
fn rebase_continue_when_resolved_to_upstream() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    assert!(!git_out(dir.path(), &["rebase", "main"]).status.success());
    write(dir.path(), "a.txt", b"main\n");
    git(dir.path(), &["add", "a.txt"]);
    assert_eq!(
        continue_operation(p(dir.path()), "rebase").unwrap(),
        ContinueOutcome::Done
    );
    assert_eq!(state(dir.path()), "normal");
    assert_eq!(
        git(dir.path(), &["symbolic-ref", "--short", "HEAD"]),
        "feat"
    );
    assert_eq!(head(dir.path()), git(dir.path(), &["rev-parse", "main"]));
}

#[test]
fn cherry_pick_continue_commits() {
    let dir = repo_dir();
    text_diverge(dir.path());
    assert!(!git_out(dir.path(), &["cherry-pick", "feat"])
        .status
        .success());
    assert_eq!(state(dir.path()), "cherry-pick");
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    let before = head(dir.path());
    assert_eq!(
        continue_operation(p(dir.path()), "cherry-pick").unwrap(),
        ContinueOutcome::Done
    );
    assert_eq!(state(dir.path()), "normal");
    assert_eq!(git(dir.path(), &["rev-parse", "HEAD~1"]), before);
    assert_eq!(git(dir.path(), &["log", "-1", "--format=%s"]), "feat");
}

/// 解成与 HEAD 相同：git 拒绝提交空的 cherry-pick，操作留在原处（实测行为，决策日志 T2）。
/// 空提交走提交框的「提交 cherry-pick」（后端带 `--allow-empty`，第 74 条）。
#[test]
fn cherry_pick_continue_resolved_to_head_is_refused_by_git() {
    let dir = repo_dir();
    text_diverge(dir.path());
    assert!(!git_out(dir.path(), &["cherry-pick", "feat"])
        .status
        .success());
    write(dir.path(), "a.txt", b"main\n");
    git(dir.path(), &["add", "a.txt"]);
    let before = head(dir.path());
    let err = continue_operation(p(dir.path()), "cherry-pick").unwrap_err();
    assert!(
        err.message.starts_with("冲突解成了与 HEAD 相同"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("is now empty"),
        "git 原文要留着：{}",
        err.message
    );
    assert_eq!(state(dir.path()), "cherry-pick");
    assert_eq!(head(dir.path()), before);
}

/// rebase 两个提交、各自冲突：解决第一个之后 Continue 停在第二个上，不算失败。
#[test]
fn rebase_continue_stops_at_next_conflict() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    write(dir.path(), "a.txt", b"feat again\n");
    commit_all(dir.path(), "feat 2");
    assert!(!git_out(dir.path(), &["rebase", "main"]).status.success());
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    let first = head(dir.path());
    assert_eq!(
        continue_operation(p(dir.path()), "rebase").unwrap(),
        ContinueOutcome::Stopped { conflicts: 1 }
    );
    assert_eq!(state(dir.path()), "rebase");
    assert_ne!(head(dir.path()), first, "第一个提交应该已经重放完");
    assert_ne!(unmerged(dir.path()), "");
}

/// 一次挑两个、各自冲突：同上。
#[test]
fn cherry_pick_sequence_continue_stops_at_next_conflict() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    write(dir.path(), "a.txt", b"feat again\n");
    commit_all(dir.path(), "feat 2");
    git(dir.path(), &["checkout", "-q", "main"]);
    assert!(!git_out(dir.path(), &["cherry-pick", "feat~1", "feat"])
        .status
        .success());
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    assert_eq!(
        continue_operation(p(dir.path()), "cherry-pick-sequence").unwrap(),
        ContinueOutcome::Stopped { conflicts: 1 }
    );
    assert_eq!(state(dir.path()), "cherry-pick-sequence");
}

/// 一次挑两个，第一个就冲突：Continue 把剩下的也挑完。
#[test]
fn cherry_pick_sequence_continue_picks_the_rest() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    write(dir.path(), "b.txt", b"second\n");
    commit_all(dir.path(), "second");
    git(dir.path(), &["checkout", "-q", "main"]);
    let before = head(dir.path());
    assert!(!git_out(dir.path(), &["cherry-pick", "feat~1", "feat"])
        .status
        .success());
    assert_eq!(state(dir.path()), "cherry-pick-sequence");
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    assert_eq!(
        continue_operation(p(dir.path()), "cherry-pick-sequence").unwrap(),
        ContinueOutcome::Done
    );
    assert_eq!(state(dir.path()), "normal");
    assert_eq!(git(dir.path(), &["rev-parse", "HEAD~2"]), before);
    assert_eq!(fs::read(dir.path().join("b.txt")).unwrap(), b"second\n");
}

#[test]
fn revert_continue_commits() {
    let dir = repo_dir();
    write(dir.path(), "a.txt", b"one\n");
    commit_all(dir.path(), "one");
    write(dir.path(), "a.txt", b"two\n");
    commit_all(dir.path(), "two");
    write(dir.path(), "a.txt", b"three\n");
    commit_all(dir.path(), "three");
    assert!(!git_out(dir.path(), &["revert", "HEAD~1"]).status.success());
    assert_eq!(state(dir.path()), "revert");
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    let before = head(dir.path());
    assert_eq!(
        continue_operation(p(dir.path()), "revert").unwrap(),
        ContinueOutcome::Done
    );
    assert_eq!(state(dir.path()), "normal");
    assert_eq!(git(dir.path(), &["rev-parse", "HEAD~1"]), before);
}

/// 前端看到的状态和执行时不一样（在外面收尾了、又开了别的）：拒绝，不猜。
#[test]
fn continue_and_abort_refuse_when_state_changed() {
    let dir = repo_dir();
    text_diverge(dir.path());
    assert!(!git_out(dir.path(), &["merge", "feat"]).status.success());
    let err = continue_operation(p(dir.path()), "rebase").unwrap_err();
    assert_eq!(err.code, "operation_changed");
    let err = abort_operation(p(dir.path()), "rebase").unwrap_err();
    assert_eq!(err.code, "operation_changed");
    assert_eq!(state(dir.path()), "merge");
    assert_ne!(unmerged(dir.path()), "");
}

#[test]
fn continue_and_abort_refuse_without_operation() {
    let dir = repo_dir();
    write(dir.path(), "a.txt", b"x\n");
    commit_all(dir.path(), "c1");
    let err = continue_operation(p(dir.path()), "normal").unwrap_err();
    assert_eq!(err.code, "no_operation");
    let err = abort_operation(p(dir.path()), "normal").unwrap_err();
    assert_eq!(err.code, "no_operation");
}

/// SVN 混合仓库的更新 / 交付自己停在 rebase 上时，收尾归它自己的横幅（要核对 journal、放回 WIP）。
#[test]
fn continue_and_abort_refuse_while_svn_sync_unfinished() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    assert!(!git_out(dir.path(), &["rebase", "main"]).status.success());
    fs::write(
        app_lib::engine::svn_journal::journal_path(p(dir.path())),
        b"{}",
    )
    .unwrap();
    let err = continue_operation(p(dir.path()), "rebase").unwrap_err();
    assert_eq!(err.code, "svn_sync_unfinished");
    let err = abort_operation(p(dir.path()), "rebase").unwrap_err();
    assert_eq!(err.code, "svn_sync_unfinished");
    assert_eq!(state(dir.path()), "rebase");
}

#[test]
fn continue_and_abort_refuse_while_sync_lock_held() {
    let dir = repo_dir();
    text_diverge(dir.path());
    assert!(!git_out(dir.path(), &["merge", "feat"]).status.success());
    // 冲突先解决掉：否则 Continue 被「还有冲突」挡下，测不到锁
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    let _lock = app_lib::engine::svn_lock::acquire(p(dir.path()), "test-op").unwrap();
    let err = continue_operation(p(dir.path()), "merge").unwrap_err();
    assert_eq!(err.code, "sync_in_progress");
    let err = abort_operation(p(dir.path()), "merge").unwrap_err();
    assert_eq!(err.code, "sync_in_progress");
    assert_eq!(state(dir.path()), "merge");
}

/// 交互式 rebase 后面还有 reword：`GIT_EDITOR=true` 会让它悄悄不改说明，拒绝，交给命令行。
#[test]
fn continue_refuses_interactive_rebase_with_reword_ahead() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    write(dir.path(), "b.txt", b"later\n");
    commit_all(dir.path(), "later");
    // 第二行（later）改成 reword；第一行（feat）会冲突停下
    let out = Command::new("git")
        .current_dir(dir.path())
        .env("GIT_SEQUENCE_EDITOR", "sed -i -e '2s/^pick/reword/'")
        .args(["rebase", "-i", "main"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(state(dir.path()), "rebase");
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    let before = head(dir.path());
    let err = continue_operation(p(dir.path()), "rebase").unwrap_err();
    assert_eq!(err.code, "rebase_needs_editor");
    assert_eq!(state(dir.path()), "rebase");
    assert_eq!(head(dir.path()), before);
}

/// rebase 停下时工作区还有没暂存的改动：git 拒绝，报错前面要有中文说明。
#[test]
fn continue_with_unstaged_changes_explains_in_chinese() {
    let dir = repo_dir();
    write(dir.path(), "other.txt", b"x\n");
    commit_all(dir.path(), "other");
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    assert!(!git_out(dir.path(), &["rebase", "main"]).status.success());
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    write(dir.path(), "other.txt", b"changed\n");
    let err = continue_operation(p(dir.path()), "rebase").unwrap_err();
    eprintln!("{}", err.message);
    assert!(
        err.message.starts_with("工作区还有没暂存的改动"),
        "{}",
        err.message
    );
    assert_eq!(state(dir.path()), "rebase");
}

/// `git am` 停下时 `repo_state` 报 `am`，收尾跑的是 `am --abort`。
#[test]
fn am_is_reported_separately_and_aborts() {
    let dir = repo_dir();
    text_diverge(dir.path());
    let before = head(dir.path());
    let patch = git(dir.path(), &["format-patch", "-1", "feat", "--stdout"]);
    let mut child = Command::new("git")
        .current_dir(dir.path())
        .args(["am"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{patch}\n").as_bytes())
        .unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(state(dir.path()), "am");
    abort_operation(p(dir.path()), "am").unwrap();
    assert_restored(dir.path(), "main", &before, &[("a.txt", b"main\n")]);
}

#[test]
fn merge_continue_in_linked_worktree() {
    let dir = repo_dir();
    let (_keep, wt) = linked_worktree(dir.path());
    text_diverge(&wt);
    assert!(!git_out(&wt, &["merge", "feat"]).status.success());
    write(&wt, "a.txt", b"resolved\n");
    git(&wt, &["add", "a.txt"]);
    assert_eq!(
        continue_operation(p(&wt), "merge").unwrap(),
        ContinueOutcome::Done
    );
    assert_eq!(state(&wt), "normal");
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%P"]).split(' ').count(),
        2
    );
}

// ---------- Abort ----------

/// HEAD、index、工作区都回到操作之前。
fn assert_restored(dir: &Path, branch: &str, oid: &str, files: &[(&str, &[u8])]) {
    assert_eq!(state(dir), "normal");
    assert_eq!(git(dir, &["symbolic-ref", "--short", "HEAD"]), branch);
    assert_eq!(head(dir), oid);
    assert_eq!(git(dir, &["status", "--porcelain"]), "");
    for (f, content) in files {
        assert_eq!(fs::read(dir.join(f)).unwrap(), *content, "{f}");
    }
}

#[test]
fn merge_abort_restores_pre_merge_state() {
    let dir = repo_dir();
    text_diverge(dir.path());
    let before = head(dir.path());
    assert!(!git_out(dir.path(), &["merge", "feat"]).status.success());
    // 解决了一半、暂存了：放弃会把它丢掉
    write(dir.path(), "a.txt", b"resolved\n");
    git(dir.path(), &["add", "a.txt"]);
    abort_operation(p(dir.path()), "merge").unwrap();
    assert_restored(dir.path(), "main", &before, &[("a.txt", b"main\n")]);
}

#[test]
fn rebase_abort_restores_branch() {
    let dir = repo_dir();
    let before = binary_rebase_conflict(dir.path(), "img.bin");
    conflicts::resolve_take_side(p(dir.path()), "img.bin", Side::Ours, false).unwrap();
    abort_operation(p(dir.path()), "rebase").unwrap();
    assert_restored(dir.path(), "feat", &before, &[("img.bin", FEAT)]);
}

#[test]
fn cherry_pick_abort_restores_head() {
    let dir = repo_dir();
    text_diverge(dir.path());
    let before = head(dir.path());
    assert!(!git_out(dir.path(), &["cherry-pick", "feat"])
        .status
        .success());
    abort_operation(p(dir.path()), "cherry-pick").unwrap();
    assert_restored(dir.path(), "main", &before, &[("a.txt", b"main\n")]);
}

/// 一次挑多个、已经挑完了几个才停下：放弃回到挑之前，已经挑过来的也撤掉。
#[test]
fn cherry_pick_sequence_abort_restores_pre_sequence_head() {
    let dir = repo_dir();
    text_diverge(dir.path());
    git(dir.path(), &["checkout", "-q", "feat"]);
    write(dir.path(), "b.txt", b"clean\n");
    commit_all(dir.path(), "clean");
    write(dir.path(), "a.txt", b"feat again\n");
    commit_all(dir.path(), "conflicting");
    git(dir.path(), &["checkout", "-q", "main"]);
    let before = head(dir.path());
    assert!(!git_out(dir.path(), &["cherry-pick", "feat~1", "feat"])
        .status
        .success());
    assert_eq!(state(dir.path()), "cherry-pick-sequence");
    assert_ne!(head(dir.path()), before, "第一个应该已经挑过来了");
    abort_operation(p(dir.path()), "cherry-pick-sequence").unwrap();
    assert_restored(dir.path(), "main", &before, &[("a.txt", b"main\n")]);
    assert!(!dir.path().join("b.txt").exists());
}

#[test]
fn revert_abort_restores_head() {
    let dir = repo_dir();
    write(dir.path(), "a.txt", b"one\n");
    commit_all(dir.path(), "one");
    write(dir.path(), "a.txt", b"two\n");
    commit_all(dir.path(), "two");
    write(dir.path(), "a.txt", b"three\n");
    commit_all(dir.path(), "three");
    let before = head(dir.path());
    assert!(!git_out(dir.path(), &["revert", "HEAD~1"]).status.success());
    abort_operation(p(dir.path()), "revert").unwrap();
    assert_restored(dir.path(), "main", &before, &[("a.txt", b"three\n")]);
}

#[test]
fn abort_in_linked_worktree() {
    let dir = repo_dir();
    let (_keep, wt) = linked_worktree(dir.path());
    let home = text_diverge(&wt);
    let before = head(&wt);
    assert!(!git_out(&wt, &["merge", "feat"]).status.success());
    abort_operation(p(&wt), "merge").unwrap();
    assert_restored(&wt, &home, &before, &[("a.txt", b"main\n")]);
    // 主工作区不受影响
    assert_eq!(state(dir.path()), "normal");
}

// ---------- 放弃之前先算会丢什么 ----------

/// rebase --abort 是 reset --hard：和冲突无关的文件，里面没提交的改动也一起丢。
#[test]
fn rebase_abort_plan_lists_unrelated_unsaved_edits() {
    let dir = repo_dir();
    let d = dir.path();
    write(d, "其他 文件.txt", b"base");
    binary_rebase_conflict(d, "img.bin");
    assert!(abort_plan(p(d), "rebase").unwrap().lost.is_empty());
    write(d, "其他 文件.txt", b"mine");
    write(d, "untracked.txt", b"kept");
    let plan = abort_plan(p(d), "rebase").unwrap();
    assert_eq!(plan.lost, ["其他 文件.txt"]);
    abort_planned(p(d), &plan).unwrap();
    assert_eq!(fs::read(d.join("其他 文件.txt")).unwrap(), b"base");
    assert_eq!(fs::read(d.join("untracked.txt")).unwrap(), b"kept");
}

/// merge --abort 会留住没暂存的改动，不能吓唬人说要丢。
#[test]
fn merge_abort_keeps_unrelated_unstaged_edits() {
    let dir = repo_dir();
    let d = dir.path();
    write(d, "other.txt", b"base");
    binary_merge_conflict(d, "img.bin");
    write(d, "other.txt", b"mine");
    let plan = abort_plan(p(d), "merge").unwrap();
    assert!(plan.lost.is_empty());
    abort_planned(p(d), &plan).unwrap();
    assert_eq!(state(d), "normal");
    assert_eq!(fs::read(d.join("other.txt")).unwrap(), b"mine");
}

/// 确认框开着时又改了文件，或那次操作已经换成了另一次：什么都不做。
#[test]
fn abort_is_refused_when_the_plan_is_out_of_date() {
    let dir = repo_dir();
    let d = dir.path();
    write(d, "other.txt", b"base");
    binary_rebase_conflict(d, "img.bin");
    let plan = abort_plan(p(d), "rebase").unwrap();
    write(d, "other.txt", b"mine");
    let e = abort_planned(p(d), &plan).unwrap_err();
    assert_eq!(e.code, "operation_changed");
    assert_eq!(fs::read(d.join("other.txt")).unwrap(), b"mine");
    assert_eq!(state(d), "rebase");

    let dir = repo_dir();
    let d = dir.path();
    binary_merge_conflict(d, "img.bin");
    let plan = abort_plan(p(d), "merge").unwrap();
    write(d, "img.bin", b"PNG\0merged");
    commit_all(d, "merged");
    git(d, &["checkout", "-q", "-b", "third", "HEAD~1"]);
    write(d, "img.bin", b"PNG\0third");
    commit_all(d, "third");
    git(d, &["checkout", "-q", "main"]);
    assert!(!git_out(d, &["merge", "third"]).status.success());
    let e = abort_planned(p(d), &plan).unwrap_err();
    assert_eq!(e.code, "operation_changed");
    assert_eq!(state(d), "merge");
}

/// 合并带来的文件暂存后又改过：git 拒绝放弃，要说清卡在哪。
#[test]
fn abort_blocked_by_an_edited_staged_file_explains_in_chinese() {
    let dir = repo_dir();
    let d = dir.path();
    let home = diverge(d, "img.bin", BASE, MAIN, FEAT);
    git(d, &["checkout", "-q", "feat"]);
    write(d, "b.txt", b"theirs");
    commit_all(d, "feat2");
    git(d, &["checkout", "-q", &home]);
    assert!(!git_out(d, &["merge", "feat"]).status.success());
    write(d, "b.txt", b"mine");
    let e = abort_operation(p(d), "merge").unwrap_err();
    assert!(e.message.contains("复制到仓库外面"), "{}", e.message);
    assert!(e.message.contains("b.txt"), "{}", e.message);
    assert_eq!(fs::read(d.join("b.txt")).unwrap(), b"mine");
    assert_eq!(state(d), "merge");
}

// ---------- 停在半路时不能切走、不能 stash ----------

/// 三种操作各停在「冲突已经解决、只差收尾」：这时 git checkout 和 git stash 都会成功，
/// 同时悄悄清掉合并状态（实测 git 2.51），之后提交就只有一个父提交。
#[test]
fn checkout_and_stash_are_refused_while_halfway() {
    for (args, name) in [
        (&["merge", "feat"][..], "merge"),
        (&["cherry-pick", "feat"], "cherry-pick"),
        (&["revert", "HEAD~1"], "revert"),
    ] {
        let dir = repo_dir();
        let d = dir.path();
        diverge(d, "img.bin", BASE, MAIN, FEAT);
        if name == "revert" {
            write(d, "img.bin", FEAT);
            commit_all(d, "again");
        }
        assert!(!git_out(d, args).status.success());
        write(d, "img.bin", b"PNG\0resolved");
        git(d, &["add", "img.bin"]);
        let tip = head(d);
        let vcs = app_lib::vcs::backend_for(p(d)).unwrap();
        for e in [
            vcs.checkout("feat").unwrap_err(),
            vcs.checkout(&tip).unwrap_err(),
            vcs.stash_push(None, true).unwrap_err(),
        ] {
            assert_eq!(e.code, "operation_in_progress", "{}", e.message);
        }
        assert_eq!(state(d), name);
        assert_eq!(git(d, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert_eq!(git(d, &["stash", "list"]), "");
        assert_eq!(stage0(d, "img.bin"), b"PNG\0resolved");
    }
}

/// rebase 停着时切走，之后 --continue 会把剩下的提交接到别的分支上。
/// stash 只在没有暂存内容时可用：解决好的冲突被收走，--continue 会跳过这个提交。
#[test]
fn rebase_refuses_checkout_and_stashing_the_resolution() {
    let dir = repo_dir();
    let d = dir.path();
    write(d, "other.txt", b"base");
    binary_rebase_conflict(d, "img.bin");
    write(d, "img.bin", b"PNG\0resolved");
    git(d, &["add", "img.bin"]);
    let vcs = app_lib::vcs::backend_for(p(d)).unwrap();
    assert_eq!(
        vcs.checkout("main").unwrap_err().code,
        "operation_in_progress"
    );
    let e = vcs.stash_push(None, false).unwrap_err();
    assert!(e.message.contains("消失"), "{}", e.message);
    assert_eq!(stage0(d, "img.bin"), b"PNG\0resolved");
    // 当前这个提交已经提交好，剩下的只是没暂存的改动：rebase --continue 要求先收走
    git(d, &["commit", "-qm", "resolved"]);
    write(d, "other.txt", b"mine");
    vcs.stash_push(None, false).unwrap();
    assert_eq!(state(d), "rebase");
}

#[test]
fn checking_out_a_remote_branch_is_refused_while_merging() {
    let dir = repo_dir();
    let d = dir.path();
    binary_merge_conflict(d, "img.bin");
    git(d, &["checkout", "-q", "--ours", "img.bin"]);
    git(d, &["add", "img.bin"]);
    git(d, &["remote", "add", "origin", p(d)]);
    git(d, &["update-ref", "refs/remotes/origin/new", "HEAD"]);
    let e = app_lib::engine::remote_branch::checkout_remote_branch(p(d), "origin/new").unwrap_err();
    assert_eq!(e.code, "operation_in_progress");
    assert_eq!(state(d), "merge");
    assert_eq!(git(d, &["branch", "--list", "new"]), "");
}

/// feat 上三个提交，在 main 上一次挑后两个，停在第一个的冲突上。
fn pick_two_stopped_at_the_first(d: &Path) {
    let home = diverge(d, "img.bin", BASE, MAIN, FEAT);
    git(d, &["checkout", "-q", "feat"]);
    write(d, "later.txt", b"later");
    commit_all(d, "later");
    git(d, &["checkout", "-q", &home]);
    assert!(!git_out(d, &["cherry-pick", "feat~1", "feat"])
        .status
        .success());
    assert_eq!(state(d), "cherry-pick-sequence");
}

/// 一次挑多个：停着时不能切走；中途直接提交之后状态看着是 normal，剩下的还没挑，同样不能切走。
#[test]
fn a_half_done_sequence_refuses_checkout() {
    let dir = repo_dir();
    let d = dir.path();
    pick_two_stopped_at_the_first(d);
    write(d, "img.bin", b"PNG\0resolved");
    git(d, &["add", "img.bin"]);
    let vcs = app_lib::vcs::backend_for(p(d)).unwrap();
    let code = |r: Result<(), app_lib::error::GitError>| r.unwrap_err().code;
    assert_eq!(code(vcs.checkout("feat")), "operation_in_progress");
    assert!(vcs.stash_push(None, true).is_err());
    git(d, &["commit", "-qm", "resolved"]);
    assert_eq!(state(d), "normal");
    assert_eq!(code(vcs.checkout("feat")), "operation_in_progress");
    git(d, &["cherry-pick", "--continue"]);
    vcs.checkout("feat").unwrap();
}

/// 停在 `git am` 上：main 与补丁都改了 a.txt。
fn am_stopped(d: &Path) {
    diverge(d, "a.txt", b"base\n", b"main\n", b"feat\n");
    let patch = git(d, &["format-patch", "-1", "feat", "--stdout"]);
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("one.patch");
    fs::write(&file, format!("{patch}\n")).unwrap();
    assert!(!git_out(d, &["am", p(&file)]).status.success());
    assert_eq!(state(d), "am");
}

#[test]
fn am_refuses_checkout() {
    let dir = repo_dir();
    let d = dir.path();
    am_stopped(d);
    let vcs = app_lib::vcs::backend_for(p(d)).unwrap();
    let e = vcs.checkout("feat").unwrap_err();
    assert_eq!(e.code, "operation_in_progress");
    assert_eq!(state(d), "am");
}

/// 除了 rebase，放弃都留着没暂存的改动：计划里不能说会丢。
#[test]
fn aborting_anything_but_a_rebase_keeps_unstaged_edits() {
    for name in ["cherry-pick", "cherry-pick-sequence", "revert", "am"] {
        let dir = repo_dir();
        let d = dir.path();
        write(d, "other.txt", b"base");
        match name {
            "cherry-pick" => {
                diverge(d, "img.bin", BASE, MAIN, FEAT);
                assert!(!git_out(d, &["cherry-pick", "feat"]).status.success());
            }
            "cherry-pick-sequence" => pick_two_stopped_at_the_first(d),
            "revert" => {
                diverge(d, "img.bin", BASE, MAIN, FEAT);
                write(d, "img.bin", FEAT);
                commit_all(d, "again");
                assert!(!git_out(d, &["revert", "HEAD~1"]).status.success());
            }
            _ => am_stopped(d),
        }
        write(d, "other.txt", b"mine");
        let plan = abort_plan(p(d), name).unwrap();
        assert!(plan.lost.is_empty(), "{name}");
        abort_planned(p(d), &plan).unwrap();
        assert_eq!(state(d), "normal", "{name}");
        assert_eq!(fs::read(d.join("other.txt")).unwrap(), b"mine", "{name}");
    }
}

/// 一次挑多个、改了已经挑完的文件但没暂存：放弃同样被拦，照提示做不会丢东西。
#[test]
fn a_blocked_sequence_abort_never_suggests_staging() {
    let dir = repo_dir();
    let d = dir.path();
    let home = diverge(d, "img.bin", BASE, MAIN, FEAT);
    git(d, &["checkout", "-q", "-b", "two", &format!("{home}~1")]);
    write(d, "picked.txt", b"one");
    commit_all(d, "clean");
    write(d, "img.bin", b"PNG\0two");
    commit_all(d, "conflicting");
    git(d, &["checkout", "-q", &home]);
    assert!(!git_out(d, &["cherry-pick", "two~1", "two"])
        .status
        .success());
    write(d, "picked.txt", b"mine");
    let e = abort_operation(p(d), "cherry-pick-sequence").unwrap_err();
    assert!(e.message.contains("暂存它没有用"), "{}", e.message);
    assert_eq!(fs::read(d.join("picked.txt")).unwrap(), b"mine");
}

/// 分支后面的提交里有同名文件：rebase --abort 会盖掉被忽略的那一份，先列出来。
#[test]
fn rebase_abort_plan_lists_ignored_files_in_the_way() {
    let dir = repo_dir();
    let d = dir.path();
    let home = diverge(d, "img.bin", BASE, MAIN, FEAT);
    git(d, &["checkout", "-q", "feat"]);
    write(d, "local.cfg", b"tracked");
    commit_all(d, "later");
    assert!(!git_out(d, &["rebase", &home]).status.success());
    fs::write(d.join(".git/info/exclude"), "*.cfg\n").unwrap();
    assert!(abort_plan(p(d), "rebase").unwrap().lost.is_empty());
    write(d, "local.cfg", b"mine");
    let plan = abort_plan(p(d), "rebase").unwrap();
    assert_eq!(plan.lost, ["local.cfg"]);
    abort_planned(p(d), &plan).unwrap();
    assert_eq!(fs::read(d.join("local.cfg")).unwrap(), b"tracked");
}

/// 被忽略的目录里、又被更深的 `!` 规则匹配到的文件：git 仍算它被忽略，照样会盖掉，也要列出来。
#[test]
fn rebase_abort_plan_lists_files_under_an_ignored_parent() {
    let dir = repo_dir();
    let d = dir.path();
    let home = diverge(d, "img.bin", BASE, MAIN, FEAT);
    git(d, &["checkout", "-q", "feat"]);
    fs::create_dir_all(d.join("A/B-1/sub")).unwrap();
    write(d, "A/B-1/sub/local.cfg", b"tracked");
    commit_all(d, "later");
    assert!(!git_out(d, &["rebase", &home]).status.success());
    fs::write(d.join(".git/info/exclude"), "!/A/**/\n/A/B-*/\n").unwrap();
    fs::create_dir_all(d.join("A/B-1/sub")).unwrap();
    write(d, "A/B-1/sub/local.cfg", b"mine");
    let plan = abort_plan(p(d), "rebase").unwrap();
    // 先看 git 真的会不会盖掉，再核对预告
    git(d, &["rebase", "--abort"]);
    assert_eq!(fs::read(d.join("A/B-1/sub/local.cfg")).unwrap(), b"tracked");
    assert_eq!(plan.lost, ["A/B-1/sub/local.cfg"]);
}

/// rebase 停在 edit：提交已经在分支上，暂存着的只是要追加的改动，stash 不会弄丢提交。
#[test]
fn stashing_at_a_rebase_edit_stop_is_allowed() {
    let dir = repo_dir();
    let d = dir.path();
    write(d, "a.txt", b"one\n");
    commit_all(d, "one");
    write(d, "a.txt", b"two\n");
    commit_all(d, "two");
    let out = std::process::Command::new("git")
        .current_dir(d)
        .env("GIT_SEQUENCE_EDITOR", "sed -i s/^pick/edit/")
        .args(["rebase", "-i", "HEAD~1"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(state(d), "rebase");
    write(d, "a.txt", b"amended\n");
    git(d, &["add", "a.txt"]);
    let vcs = app_lib::vcs::backend_for(p(d)).unwrap();
    vcs.stash_push(None, false).unwrap();
    git(d, &["rebase", "--continue"]);
    assert_eq!(git(d, &["log", "-1", "--format=%s"]), "two");
}

/// 合并里删掉的文件，原地又放了一份新的：git 不敢放弃，要有中文说明。
#[test]
fn merge_abort_blocked_by_an_untracked_file_explains_in_chinese() {
    let dir = repo_dir();
    let d = dir.path();
    write(d, "gone.txt", b"base");
    let home = diverge(d, "img.bin", BASE, MAIN, FEAT);
    git(d, &["checkout", "-q", "feat"]);
    git(d, &["rm", "-q", "gone.txt"]);
    commit_all(d, "delete");
    git(d, &["checkout", "-q", &home]);
    assert!(!git_out(d, &["merge", "feat"]).status.success());
    write(d, "gone.txt", b"mine");
    let e = abort_operation(p(d), "merge").unwrap_err();
    assert!(e.message.contains("未跟踪的文件"), "{}", e.message);
    assert_eq!(fs::read(d.join("gone.txt")).unwrap(), b"mine");
    assert_eq!(state(d), "merge");
}
