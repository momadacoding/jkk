#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
use app_lib::commands::ops;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn run_git(dir: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .expect("git not found");
    assert!(status.success(), "git {args:?} failed");
}

fn repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.email", "test@test.com"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    // 关掉行尾转换，否则 checkout 出来的是 CRLF，测试就变成在测 autocrlf 了
    run_git(dir.path(), &["config", "core.autocrlf", "false"]);
    fs::write(dir.path().join("tracked.txt"), "original\n").unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "c1"]);
    dir
}

fn p(dir: &TempDir) -> String {
    dir.path().to_str().unwrap().to_string()
}

fn git_out(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git not found");
    assert!(out.status.success(), "git {args:?} failed");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 只有 `git init` 和身份配置，没有任何提交。
fn unborn_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.email", "test@test.com"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    run_git(dir.path(), &["config", "core.autocrlf", "false"]);
    dir
}

#[test]
fn discards_a_worktree_modification() {
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "messed up\n").unwrap();

    ops::discard(p(&dir), vec!["tracked.txt".into()], false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "original\n"
    );
}

#[test]
fn discarding_unstaged_keeps_what_was_already_staged() {
    // Unstaged 区的 Discard 只该回退「工作区相对暂存区」的那部分。
    // 连暂存的改动一起抹掉是另一回事，那是 Staged 区的语义。
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "staged version\n").unwrap();
    run_git(dir.path(), &["add", "tracked.txt"]);
    fs::write(dir.path().join("tracked.txt"), "further edits\n").unwrap();

    ops::discard(p(&dir), vec!["tracked.txt".into()], false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "staged version\n"
    );
}

#[test]
fn discarding_staged_goes_all_the_way_back_to_head() {
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "staged version\n").unwrap();
    run_git(dir.path(), &["add", "tracked.txt"]);

    ops::discard(p(&dir), vec!["tracked.txt".into()], true).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "original\n"
    );
    let out = Command::new("git")
        .current_dir(dir.path())
        .args(["diff", "--cached", "--name-only"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        "暂存区应该也干净了"
    );
}

// `--` 之后的路径 git 仍按 glob 匹配：`f[1].txt` 匹配得到 `f1.txt`。discard 不可逆，
// 抹掉或删掉一个用户没选中的文件就是数据丢失（实测 2026-11-04，见 vcs_backend.rs 的同类测试）。

/// 只提交了 `f1.txt` 的仓库；`f[1].txt` 由各测试自己决定是否跟踪。
fn glob_repo(track_bracket: bool) -> TempDir {
    let dir = repo();
    fs::write(dir.path().join("f1.txt"), "one\n").unwrap();
    if track_bracket {
        fs::write(dir.path().join("f[1].txt"), "bracket\n").unwrap();
    }
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "glob pair"]);
    dir
}

#[test]
fn discarding_a_bracket_name_keeps_unstaged_edits_of_the_file_it_globs_to() {
    let dir = glob_repo(true);
    fs::write(dir.path().join("f1.txt"), "precious\n").unwrap();
    fs::write(dir.path().join("f[1].txt"), "throw away\n").unwrap();

    ops::discard(p(&dir), vec!["f[1].txt".into()], false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("f[1].txt")).unwrap(),
        "bracket\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("f1.txt")).unwrap(),
        "precious\n",
        "没选中的 f1.txt 不能被一起抹掉"
    );
}

#[test]
fn discarding_a_staged_bracket_name_keeps_staged_edits_of_the_file_it_globs_to() {
    let dir = glob_repo(true);
    fs::write(dir.path().join("f1.txt"), "precious\n").unwrap();
    fs::write(dir.path().join("f[1].txt"), "throw away\n").unwrap();
    run_git(dir.path(), &["add", "-A"]);

    ops::discard(p(&dir), vec!["f[1].txt".into()], true).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("f1.txt")).unwrap(),
        "precious\n",
        "没选中的 f1.txt 不能被一起退回 HEAD"
    );
    assert_eq!(
        git_out(dir.path(), &["diff", "--cached", "--name-only"]),
        "f1.txt",
        "f1.txt 的暂存必须还在，f[1].txt 的必须没了"
    );
}

#[test]
fn discarding_a_staged_new_bracket_name_does_not_delete_the_file_it_globs_to() {
    // 走 `git rm -f` 那条路径：f[1].txt 不在 HEAD 里
    let dir = glob_repo(false);
    fs::write(dir.path().join("f1.txt"), "precious\n").unwrap();
    fs::write(dir.path().join("f[1].txt"), "new\n").unwrap();
    run_git(
        dir.path(),
        &["--literal-pathspecs", "add", "--", "f1.txt", "f[1].txt"],
    );

    ops::discard(p(&dir), vec!["f[1].txt".into()], true).unwrap();

    assert!(!dir.path().join("f[1].txt").exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("f1.txt")).unwrap(),
        "precious\n",
        "没选中的 f1.txt 不能被 git rm -f 一起删掉"
    );
    assert_eq!(
        git_out(dir.path(), &["diff", "--cached", "--name-only"]),
        "f1.txt"
    );
}

#[test]
fn deletes_an_untracked_file() {
    // git 里没有它的任何副本，除了删掉别无选择
    let dir = repo();
    fs::write(dir.path().join("scratch.png"), "junk").unwrap();

    ops::discard(p(&dir), vec!["scratch.png".into()], false).unwrap();

    assert!(!dir.path().join("scratch.png").exists());
}

#[test]
fn discarding_a_staged_new_file_removes_it_from_index_and_disk() {
    let dir = repo();
    fs::write(dir.path().join("fresh.txt"), "new\n").unwrap();
    run_git(dir.path(), &["add", "fresh.txt"]);

    ops::discard(p(&dir), vec!["fresh.txt".into()], true).unwrap();

    assert!(!dir.path().join("fresh.txt").exists());
    let out = Command::new("git")
        .current_dir(dir.path())
        .args(["diff", "--cached", "--name-only"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        "索引里不该还留着它"
    );
}

#[test]
fn handles_a_mixed_selection_in_one_call() {
    // 多选之后一次 discard，三类文件混在一起是常态
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "messed up\n").unwrap();
    fs::write(dir.path().join("scratch.png"), "junk").unwrap();
    fs::write(dir.path().join("second.txt"), "also new").unwrap();

    ops::discard(
        p(&dir),
        vec![
            "tracked.txt".into(),
            "scratch.png".into(),
            "second.txt".into(),
        ],
        false,
    )
    .unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "original\n"
    );
    assert!(!dir.path().join("scratch.png").exists());
    assert!(!dir.path().join("second.txt").exists());
}

#[test]
fn leaves_files_that_were_not_selected_alone() {
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "messed up\n").unwrap();
    fs::write(dir.path().join("keep-me.txt"), "precious").unwrap();

    ops::discard(p(&dir), vec!["tracked.txt".into()], false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("keep-me.txt")).unwrap(),
        "precious"
    );
}

#[test]
fn an_empty_selection_is_a_no_op() {
    // 空 pathspec 会被 git 当成「全部」，那就成了一次误伤全仓库的 discard
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "messed up\n").unwrap();

    ops::discard(p(&dir), vec![], false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "messed up\n"
    );
}

#[test]
fn discards_a_file_inside_a_subdirectory() {
    let dir = repo();
    fs::create_dir_all(dir.path().join("src/deep")).unwrap();
    fs::write(dir.path().join("src/deep/a.txt"), "v1\n").unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "c2"]);
    fs::write(dir.path().join("src/deep/a.txt"), "broken\n").unwrap();

    ops::discard(p(&dir), vec!["src/deep/a.txt".into()], false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("src/deep/a.txt")).unwrap(),
        "v1\n"
    );
}

#[test]
fn staged_discard_stops_instead_of_deleting_when_head_cannot_be_read() {
    // finding #1 的回归测试。
    //
    // 实测（2026-09-13）：删掉 HEAD 的 tree 对象之后，`git ls-tree -r HEAD` 报
    // `fatal: not a tree object` 退出 128，而 `git rm -f` 照样退出 0 并把文件删掉。
    // 旧实现把 ls-tree 的**任何**失败都当成「HEAD 里什么都没有」，于是一个明明在
    // HEAD 里、本该被恢复成 original 的文件，会被分进 rm 桶直接删除——用户点的是
    // 「丢弃改动」，拿到的是「文件没了」。
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "staged version\n").unwrap();
    run_git(dir.path(), &["add", "tracked.txt"]);

    let tree = git_out(dir.path(), &["rev-parse", "HEAD^{tree}"]);
    let obj = dir
        .path()
        .join(".git/objects")
        .join(&tree[..2])
        .join(&tree[2..]);
    assert!(obj.exists(), "fixture 期望松散对象：{}", obj.display());
    fs::remove_file(&obj).unwrap();

    let err = ops::discard(p(&dir), vec!["tracked.txt".into()], true)
        .expect_err("HEAD 读不出来时必须报错，不能当成空 HEAD");

    // 关键断言：文件还在，而且一个字节都没动过
    assert!(
        dir.path().join("tracked.txt").exists(),
        "文件被删了——这正是 finding #1 的后果：{}",
        err.message
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "staged version\n",
        "分类都没做成就不该动任何文件"
    );
}

#[test]
fn staged_discard_stops_instead_of_deleting_when_the_branch_ref_is_corrupt() {
    // 同一个缺陷的第二种形态，由对抗性 review 指出（2026-09-13）。
    //
    // 上一条测试删的是 tree 对象，此时 `show-ref --verify` 仍然成功；这里损坏的是
    // **分支 ref 本身**（指向一个不存在的 OID），`show-ref --verify --quiet` 退出
    // 128 `bad ref`。只判「show-ref 有没有失败」的写法会把它当成「ref 不存在」，
    // 也就是空仓库，于是文件又落进 rm 桶——而 `git rm -f` 照样退出 0 并删掉它。
    //
    // 实测的退出码区分（这是判定必须看退出码而非成败的理由）：
    //   ref 文件不存在（真 unborn）→ 1
    //   ref 指向不存在的 OID       → 128
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "staged version\n").unwrap();
    run_git(dir.path(), &["add", "tracked.txt"]);

    let head_ref = git_out(dir.path(), &["symbolic-ref", "--quiet", "HEAD"]);
    fs::write(
        dir.path().join(".git").join(&head_ref),
        "0123456789012345678901234567890123456789",
    )
    .unwrap();

    let err = ops::discard(p(&dir), vec!["tracked.txt".into()], true)
        .expect_err("分支 ref 损坏时必须报错，不能当成空仓库");

    assert!(
        dir.path().join("tracked.txt").exists(),
        "文件被删了：{}",
        err.message
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "staged version\n"
    );
    // 病根要说出来：`ls-tree` 只会报 `not a tree object`，对用户没有信息量
    assert!(
        err.message.contains(&head_ref),
        "错误里应指出是哪个 ref 坏了：{}",
        err.message
    );
}

#[test]
fn staged_discard_stops_instead_of_deleting_when_the_branch_ref_is_malformed() {
    // 第三种形态：分支 ref 文件在，但内容不是合法的 OID。
    //
    // 这一条是对抗性 review 争议的焦点，所以断言的是**真实代码路径的结果**，
    // 不是推理。实测（2026-09-13）：此时 `git symbolic-ref --quiet HEAD` 退出 128
    // `fatal: No such ref: HEAD`——git 连 HEAD 都读不出来，根本走不到 `show-ref`。
    // 于是 head_is_unborn 在第一步就返回 false，discard 抛出，文件保持不动。
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "staged version\n").unwrap();
    run_git(dir.path(), &["add", "tracked.txt"]);

    let head_ref = git_out(dir.path(), &["symbolic-ref", "--quiet", "HEAD"]);
    fs::write(dir.path().join(".git").join(&head_ref), "not-a-sha-at-all").unwrap();

    let err = ops::discard(p(&dir), vec!["tracked.txt".into()], true)
        .expect_err("HEAD 读不出来时必须报错");

    assert!(
        dir.path().join("tracked.txt").exists(),
        "文件被删了：{}",
        err.message
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("tracked.txt")).unwrap(),
        "staged version\n",
        "暂存的那一版内容必须原封不动"
    );
    // 索引也不能被动过
    let staged = Command::new("git")
        .current_dir(dir.path())
        .args(["diff", "--cached", "--name-only"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&staged.stdout).contains("tracked.txt"),
        "暂存区不该被清掉"
    );
}

#[test]
fn an_unborn_head_pointing_at_a_slash_prefixed_name_is_still_unborn() {
    // `for-each-ref refs/heads/svn` 会按路径前缀匹配到 `refs/heads/svn/base`，
    // 把「HEAD 指向的 ref 不存在」误判成「存在」。spec D10 的基线分支就叫
    // `svn/base`，所以这个形态在本项目里是会真实出现的，不是造出来的边界。
    // `show-ref --verify` 是精确匹配，实测退出 1，判定正确。
    let dir = repo();
    run_git(dir.path(), &["branch", "svn/base"]);
    run_git(dir.path(), &["symbolic-ref", "HEAD", "refs/heads/svn"]);
    fs::write(dir.path().join("fresh.txt"), "new\n").unwrap();
    run_git(dir.path(), &["add", "fresh.txt"]);

    // HEAD 确实没有提交，fresh.txt 也确实不在任何 HEAD 树里 → 应当照常删掉
    ops::discard(p(&dir), vec!["fresh.txt".into()], true).unwrap();

    assert!(!dir.path().join("fresh.txt").exists());
}

#[test]
fn staged_discard_of_a_new_file_still_works_in_a_repo_with_no_commits() {
    // 守住 finding #1 修复时最容易过度纠正的那条合法路径：
    // `git ls-tree HEAD` 在还没有任何提交的仓库里必然失败（实测退出 128
    // `Not a valid object name HEAD`），而那正是「HEAD 里什么都没有」的正常表达，
    // 不是错误。此时丢弃一个已暂存的新文件，应当把它从索引和磁盘一起去掉。
    let dir = unborn_repo();
    fs::write(dir.path().join("fresh.txt"), "new\n").unwrap();
    run_git(dir.path(), &["add", "fresh.txt"]);

    ops::discard(p(&dir), vec!["fresh.txt".into()], true).unwrap();

    assert!(!dir.path().join("fresh.txt").exists());
}

#[test]
fn a_failed_stage_says_what_was_already_done_and_what_was_not() {
    // finding #4 的回归测试。
    //
    // 三个阶段都不可回滚——`git checkout` 抹掉的工作区内容没有副本可取回——所以
    // 失败时唯一能补救的是让用户知道仓库停在哪。旧实现只把底层那条 git stderr
    // 抛上去，界面上看不出「前面的恢复是不是已经生效」「剩下的文件还在不在」。
    //
    // 用 `git checkout -- nonexistent.txt` 触发第一阶段失败（实测退出 1）。
    let dir = repo();
    fs::write(dir.path().join("scratch.png"), "junk").unwrap();

    let err = ops::discard(
        p(&dir),
        vec!["nonexistent.txt".into(), "scratch.png".into()],
        false,
    )
    .expect_err("第一阶段失败必须报错");

    assert_eq!(err.code, "discard_partial");
    assert!(
        err.message.contains("scratch.png"),
        "没被处理的文件必须说出来：{}",
        err.message
    );
    // 出错之后不再执行更不可逆的步骤
    assert!(
        dir.path().join("scratch.png").exists(),
        "第一阶段失败后不该继续删未跟踪文件"
    );
}

#[cfg(windows)]
#[test]
fn a_locked_untracked_file_reports_which_ones_were_already_deleted() {
    // 删未跟踪文件是逐个做的，所以这一阶段能精确说出卡在哪个文件上、
    // 前面哪些已经删掉了。模拟 Unity 抓着资源文件不放的情形。
    use std::os::windows::fs::OpenOptionsExt;

    let dir = repo();
    fs::write(dir.path().join("first.png"), "junk").unwrap();
    fs::write(dir.path().join("locked.png"), "junk").unwrap();
    // share_mode(0) 是完全独占，连删除都不允许；Rust 默认的打开方式带
    // FILE_SHARE_DELETE，那样文件照样能删掉，测不出东西来
    let _held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.path().join("locked.png"))
        .unwrap();

    let err = ops::discard(
        p(&dir),
        vec!["first.png".into(), "locked.png".into()],
        false,
    )
    .expect_err("锁住的文件删不掉，必须报错");

    assert_eq!(err.code, "discard_partial");
    assert!(
        err.message.contains("first.png"),
        "已经删掉的要说出来：{}",
        err.message
    );
    assert!(
        err.message.contains("locked.png"),
        "卡在哪个文件要说出来：{}",
        err.message
    );
    assert!(!dir.path().join("first.png").exists());
    assert!(dir.path().join("locked.png").exists());
}

fn read(dir: &TempDir, file: &str) -> String {
    fs::read_to_string(dir.path().join(file)).unwrap()
}

fn plan(dir: &TempDir, file: &str, staged: bool) -> app_lib::engine::ops::DiscardPlan {
    app_lib::engine::ops::discard_plan(&p(dir), &[file.to_string()], staged).unwrap()
}

/// 被拒绝，而且什么都没动。
fn assert_blocked(dir: &TempDir, files: &[&str], staged: bool) {
    let before = git_out(dir.path(), &["status", "--porcelain", "-uall"]);
    let files = files.iter().map(|f| f.to_string()).collect();
    let e = ops::discard(p(dir), files, staged).unwrap_err();
    assert_eq!(e.code, "discard_blocked", "{}", e.message);
    let after = git_out(dir.path(), &["status", "--porcelain", "-uall"]);
    assert_eq!(before, after);
}

#[test]
fn an_intent_to_add_file_is_removed_not_emptied() {
    // 暂存区里只有名字：checkout 会把内容清空，还报成功
    for staged in [false, true] {
        let dir = repo();
        fs::write(dir.path().join("n.txt"), "NEW\n").unwrap();
        run_git(dir.path(), &["add", "-N", "n.txt"]);
        assert_eq!(plan(&dir, "n.txt", staged).remove, ["n.txt"]);
        ops::discard(p(&dir), vec!["n.txt".into()], staged).unwrap();
        assert!(!dir.path().join("n.txt").exists());
        assert_eq!(git_out(dir.path(), &["status", "--porcelain"]), "");
    }
}

#[test]
fn discarding_a_staged_untracking_restores_the_file() {
    // git rm --cached：文件还在磁盘上，算未跟踪；HEAD 里有它，不能删
    for ignored in [false, true] {
        let dir = repo();
        run_git(dir.path(), &["rm", "-q", "--cached", "tracked.txt"]);
        fs::write(dir.path().join("tracked.txt"), "MY EDIT\n").unwrap();
        if ignored {
            fs::write(dir.path().join(".git/info/exclude"), "tracked.txt\n").unwrap();
        }
        let plan = plan(&dir, "tracked.txt", true);
        assert_eq!(plan.restore, ["tracked.txt"]);
        assert_eq!(plan.overwritten, ["tracked.txt"], "本地内容会丢，要说出来");
        ops::discard(p(&dir), vec!["tracked.txt".into()], true).unwrap();
        assert_eq!(read(&dir, "tracked.txt"), "original\n");
        assert_eq!(git_out(dir.path(), &["status", "--porcelain"]), "");
    }
}

#[test]
fn edits_made_after_staging_are_reported_as_lost() {
    // 界面上的列表可能还没刷新，只有现查磁盘才知道
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "staged\n").unwrap();
    run_git(dir.path(), &["add", "tracked.txt"]);
    // 内容没变、只是重新存了一遍的不算
    fs::write(dir.path().join("tracked.txt"), "staged\n").unwrap();
    assert!(plan(&dir, "tracked.txt", true).overwritten.is_empty());
    fs::write(dir.path().join("tracked.txt"), "later\n").unwrap();
    assert_eq!(plan(&dir, "tracked.txt", true).overwritten, ["tracked.txt"]);
    // Unstaged 区丢的本来就是这部分，不用另说
    assert!(plan(&dir, "tracked.txt", false).overwritten.is_empty());
    // 磁盘上已经删掉的没有内容可丢
    fs::remove_file(dir.path().join("tracked.txt")).unwrap();
    assert!(plan(&dir, "tracked.txt", true).overwritten.is_empty());
}

#[test]
fn working_out_the_plan_does_not_touch_the_index() {
    // 写了的话，监听会当成外部变化，弹个确认框就多刷新一轮
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "staged\n").unwrap();
    run_git(dir.path(), &["add", "tracked.txt"]);
    let file = fs::File::options()
        .write(true)
        .open(dir.path().join("tracked.txt"))
        .unwrap();
    let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    file.set_modified(past).unwrap();
    drop(file);
    let before = fs::read(dir.path().join(".git/index")).unwrap();
    assert!(plan(&dir, "tracked.txt", true).overwritten.is_empty());
    assert_eq!(before, fs::read(dir.path().join(".git/index")).unwrap());
}

#[test]
fn a_broken_submodule_does_not_block_the_other_files() {
    let dir = repo_with_submodule();
    let sub = dir.path().join("sub");
    fs::write(sub.join("s.txt"), "s2").unwrap();
    run_git(&sub, &["commit", "-q", "-am", "s2"]);
    fs::write(dir.path().join("tracked.txt"), "staged\n").unwrap();
    run_git(dir.path(), &["add", "sub", "tracked.txt"]);
    fs::write(dir.path().join("tracked.txt"), "later\n").unwrap();
    fs::remove_dir_all(sub.join(".git")).unwrap();
    fs::write(sub.join(".git"), "gitdir: ../nowhere\n").unwrap();
    let files = ["tracked.txt".to_string(), "sub".to_string()];
    let plan = app_lib::engine::ops::discard_plan(&p(&dir), &files, true).unwrap();
    assert_eq!(plan.overwritten, ["tracked.txt"]);
}

#[test]
fn a_plain_staged_deletion_overwrites_nothing() {
    let dir = repo();
    run_git(dir.path(), &["rm", "-q", "tracked.txt"]);
    assert!(plan(&dir, "tracked.txt", true).overwritten.is_empty());
    ops::discard(p(&dir), vec!["tracked.txt".into()], true).unwrap();
    assert_eq!(read(&dir, "tracked.txt"), "original\n");
}

#[test]
fn a_file_replaced_by_a_directory_does_not_wipe_the_directory() {
    for staged in [false, true] {
        let dir = repo();
        fs::remove_file(dir.path().join("tracked.txt")).unwrap();
        if staged {
            run_git(dir.path(), &["add", "-A"]);
        }
        fs::create_dir(dir.path().join("tracked.txt")).unwrap();
        // 空目录挡不住
        assert_eq!(plan(&dir, "tracked.txt", staged).restore, ["tracked.txt"]);
        fs::write(dir.path().join("tracked.txt/x.txt"), "precious").unwrap();
        assert_blocked(&dir, &["tracked.txt"], staged);
        assert_eq!(read(&dir, "tracked.txt/x.txt"), "precious");
    }
}

#[test]
fn a_directory_replaced_by_a_file_does_not_delete_the_file() {
    let dir = repo();
    fs::create_dir(dir.path().join("dir")).unwrap();
    fs::write(dir.path().join("dir/x"), "x").unwrap();
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "c2"]);
    fs::remove_dir_all(dir.path().join("dir")).unwrap();
    fs::write(dir.path().join("dir"), "precious").unwrap();
    assert_blocked(&dir, &["dir/x"], false);
    assert_eq!(read(&dir, "dir"), "precious");
}

#[test]
fn a_case_only_rename_does_not_lose_the_shared_file() {
    let dir = repo();
    if git_out(
        dir.path(),
        &["config", "--default", "false", "core.ignorecase"],
    ) != "true"
    {
        return; // 大小写敏感的磁盘上本来就是两个文件
    }
    run_git(dir.path(), &["mv", "tracked.txt", "Tracked.txt"]);
    fs::write(dir.path().join("Tracked.txt"), "EDIT\n").unwrap();
    assert_blocked(&dir, &["tracked.txt"], true);
    assert_blocked(&dir, &["tracked.txt", "Tracked.txt"], true);
    assert_eq!(read(&dir, "Tracked.txt"), "EDIT\n");
}

#[test]
fn an_empty_plan_touches_nothing() {
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "messed up\n").unwrap();
    let plan = app_lib::engine::ops::discard_plan(&p(&dir), &[], false).unwrap();
    assert_eq!(plan, Default::default());
}

/// 仓库外面的目录，里面有一个和仓库同名的文件和一个只有这里才有的文件。
#[cfg(windows)]
fn outside(name: &str) -> TempDir {
    let ext = TempDir::new().unwrap();
    fs::write(ext.path().join(name), "EXTERNAL").unwrap();
    fs::create_dir(ext.path().join("sub")).unwrap();
    fs::write(ext.path().join("sub/precious"), "precious").unwrap();
    ext
}

#[cfg(windows)]
fn junction(link: &std::path::Path, target: &std::path::Path) {
    let ok = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, target])
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "mklink /J");
}

#[cfg(windows)]
fn assert_outside_untouched(ext: &TempDir, name: &str) {
    assert_eq!(read(ext, name), "EXTERNAL");
    assert_eq!(read(ext, "sub/precious"), "precious");
}

/// Git for Windows 会顺着联接把外面的目录清空，退出码还是 0。
#[cfg(windows)]
#[test]
fn a_file_replaced_by_a_junction_does_not_wipe_what_it_points_to() {
    for staged in [false, true] {
        let dir = repo();
        let ext = outside("x");
        fs::remove_file(dir.path().join("tracked.txt")).unwrap();
        if staged {
            run_git(dir.path(), &["add", "-A"]);
        }
        junction(&dir.path().join("tracked.txt"), ext.path());
        assert_blocked(&dir, &["tracked.txt"], staged);
        assert_outside_untouched(&ext, "x");
    }
}

#[cfg(windows)]
#[test]
fn a_file_below_a_junction_does_not_write_or_delete_outside() {
    // 提交过的文件会被覆盖，新加的文件会被删掉
    for (committed, staged) in [(true, false), (true, true), (false, true)] {
        let dir = repo();
        let ext = outside("x");
        fs::create_dir(dir.path().join("dir")).unwrap();
        fs::write(dir.path().join("dir/x"), "x").unwrap();
        run_git(dir.path(), &["add", "-A"]);
        if committed {
            run_git(dir.path(), &["commit", "-m", "c2"]);
            if staged {
                run_git(dir.path(), &["rm", "-q", "--cached", "dir/x"]);
            }
        }
        fs::remove_dir_all(dir.path().join("dir")).unwrap();
        junction(&dir.path().join("dir"), ext.path());
        assert_blocked(&dir, &["dir/x"], staged);
        assert_outside_untouched(&ext, "x");
    }
}

/// 提交过一个子模块 `sub`，里面有 `s.txt`。
fn repo_with_submodule() -> TempDir {
    let dir = repo();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    run_git(&sub, &["init", "-q"]);
    run_git(&sub, &["config", "user.email", "test@test.com"]);
    run_git(&sub, &["config", "user.name", "Test"]);
    fs::write(sub.join("s.txt"), "s").unwrap();
    run_git(&sub, &["add", "."]);
    run_git(&sub, &["commit", "-q", "-m", "s"]);
    run_git(
        dir.path(),
        &["-c", "advice.addEmbeddedRepo=false", "add", "sub"],
    );
    run_git(dir.path(), &["commit", "-q", "-m", "c2"]);
    dir
}

#[test]
fn a_directory_is_only_spared_when_the_version_restored_is_a_submodule() {
    // 一版是子模块、一版是文件；磁盘上的目录里有别的东西
    for staged in [false, true] {
        let dir = repo_with_submodule();
        let sub = dir.path().join("sub");
        if staged {
            // HEAD 里是文件，暂存区里是子模块
            run_git(dir.path(), &["mv", "sub", "other"]);
            fs::write(&sub, "file").unwrap();
            run_git(dir.path(), &["add", "sub"]);
            run_git(dir.path(), &["commit", "-q", "-m", "c3"]);
            fs::remove_file(&sub).unwrap();
            fs::rename(dir.path().join("other"), &sub).unwrap();
            run_git(dir.path(), &["add", "sub"]);
        } else {
            // HEAD 里是子模块，暂存区里是文件
            fs::remove_dir_all(sub.join(".git")).unwrap();
            fs::remove_dir_all(&sub).unwrap();
            fs::write(&sub, "file").unwrap();
            run_git(dir.path(), &["add", "sub"]);
            fs::remove_file(&sub).unwrap();
            fs::create_dir(&sub).unwrap();
        }
        fs::write(sub.join("u"), "precious").unwrap();
        assert_blocked(&dir, &["sub"], staged);
        assert_eq!(read(&dir, "sub/u"), "precious");
    }
}

#[test]
fn discarding_the_staged_removal_of_a_submodule_keeps_its_files() {
    let dir = repo_with_submodule();
    run_git(dir.path(), &["rm", "-q", "--cached", "sub"]);
    assert!(plan(&dir, "sub", true).overwritten.is_empty());
    ops::discard(p(&dir), vec!["sub".into()], true).unwrap();
    assert_eq!(read(&dir, "sub/s.txt"), "s");
    assert_eq!(git_out(dir.path(), &["status", "--porcelain"]), "");
}

#[test]
fn the_plan_reaches_the_dialog_with_the_names_it_expects() {
    // 对应 src/engine/discardConfirm.ts 的 DiscardPlan；字段名对不上时前端只会读到 undefined
    let dir = repo();
    fs::write(dir.path().join("tracked.txt"), "edit\n").unwrap();
    fs::write(dir.path().join("new.txt"), "n\n").unwrap();
    fs::write(dir.path().join("named.txt"), "n\n").unwrap();
    run_git(dir.path(), &["add", "-N", "named.txt"]);
    let files = ["tracked.txt", "new.txt", "named.txt"].map(String::from);
    let plan = ops::discard_plan(p(&dir), files.to_vec(), false).unwrap();
    assert_eq!(
        serde_json::to_value(plan).unwrap(),
        serde_json::json!({
            "restore": ["tracked.txt"],
            "remove": ["named.txt"],
            "unlink": ["new.txt"],
            "overwritten": [],
        })
    );
}
