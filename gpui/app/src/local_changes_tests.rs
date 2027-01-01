//! 读状态、写 index 接到真 git 上。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

// 不用 `super::*`：它带进来的 gpui `test` 宏会让 `#[test]` 展开失败
use super::commit_box::{ask_first, commit, mark_local, staged_now, svn_head};
use super::conflicts::Asked;
use super::file_actions::{discard_files, Action};
use super::{conflicted_among, index, read, write_index, Loaded, Section};
use crate::test_repo::{Repo, SvnRepo};
use jkk_core::engine::conflicts::ConflictCase;
use jkk_core::engine::ops::discard_plan;
use jkk_core::error::GitError;
use jkk_view::changes::commit::{commit_gate, Draft};
use jkk_view::changes::confirm::{describe_discard, discard_targets, stage_conflicts, Discard};

fn files(l: &Loaded, section: Section) -> Vec<String> {
    l.changes.section(section).files()
}

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}

#[test]
fn staging_moves_only_the_named_files() {
    let repo = Repo::new("stage");
    repo.write("a[1].txt", b"1\n");
    repo.write("a1.txt", b"1\n");
    repo.commit();
    repo.write("a[1].txt", b"1\n2\n");
    repo.write("a1.txt", b"1\n2\n");
    repo.write("中文 名.txt", b"n\n");

    // 方括号不能当成通配符，把 a1.txt 也带上
    write_index(
        repo.path(),
        Section::Unstaged,
        &paths(&["a[1].txt", "中文 名.txt"]),
    )
    .unwrap();
    let l = read(repo.path()).unwrap();
    assert_eq!(files(&l, Section::Unstaged), ["a1.txt"]);
    let mut staged = files(&l, Section::Staged);
    staged.sort();
    assert_eq!(staged, ["a[1].txt", "中文 名.txt"]);
    assert_eq!(l.counts[index(Section::Staged)]["a[1].txt"], (1, 0));

    write_index(repo.path(), Section::Staged, &paths(&["a[1].txt"])).unwrap();
    let l = read(repo.path()).unwrap();
    assert_eq!(files(&l, Section::Staged), ["中文 名.txt"]);
}

#[test]
fn the_check_before_a_commit_sees_what_was_just_staged_elsewhere() {
    let svn = SvnRepo::new("staged-now");
    svn.wc.write("zz-new.txt", b"1\n");
    svn.wc.git(&["add", "-f", "zz-new.txt"]);
    assert_eq!(staged_now(svn.wc.path(), Vec::new()), ["zz-new.txt"]);
    // 不是 SVN 混合仓库的不核对，也就不读
    let plain = Repo::new("staged-now-git");
    assert_eq!(staged_now(plain.path(), paths(&["x"])), ["x"]);
}

#[test]
fn an_empty_list_never_means_everything() {
    let repo = Repo::new("empty");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.write("a.txt", b"2\n");
    repo.write("b.txt", b"b\n");
    repo.git(&["add", "b.txt"]);
    write_index(repo.path(), Section::Unstaged, &[]).unwrap();
    write_index(repo.path(), Section::Staged, &[]).unwrap();
    let l = read(repo.path()).unwrap();
    assert_eq!(files(&l, Section::Unstaged), ["a.txt"]);
    assert_eq!(files(&l, Section::Staged), ["b.txt"]);
}

#[test]
fn staging_works_before_the_first_commit() {
    let repo = Repo::new("unborn");
    repo.write("a.txt", b"1\n");
    write_index(repo.path(), Section::Unstaged, &paths(&["a.txt"])).unwrap();
    let staged = read(repo.path()).unwrap();
    assert_eq!(files(&staged, Section::Staged), ["a.txt"]);
    write_index(repo.path(), Section::Staged, &paths(&["a.txt"])).unwrap();
    let back = read(repo.path()).unwrap();
    assert_eq!(files(&back, Section::Unstaged), ["a.txt"]);
}

#[test]
fn a_real_conflict_is_held_up_until_its_markers_are_gone() {
    let repo = Repo::new("conflict");
    repo.write("a.txt", b"base\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("a.txt", b"side\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-"]);
    repo.write("a.txt", b"main\n");
    repo.commit();
    let merged = std::process::Command::new("git")
        .current_dir(&repo.0)
        .args(["merge", "-q", "side"])
        .output()
        .unwrap();
    assert!(!merged.status.success(), "应当冲突");

    let ask = |l: &Loaded| {
        stage_conflicts(
            &paths(&["a.txt"]),
            &l.status.unstaged,
            l.conflicts.as_deref(),
        )
    };
    let l = read(repo.path()).unwrap();
    assert_eq!(l.conflicts.as_ref().unwrap()[0].case, ConflictCase::Markers);
    assert!(l.counts[index(Section::Unstaged)].is_empty());
    assert!(ask(&l).is_some());

    // 列表还没刷新、不知道它冲突了：不能直接暂存
    let stage = |asked: &[&str]| {
        Action::Move(Section::Unstaged, paths(&["a.txt"]), paths(asked)).run(repo.path())
    };
    let e = stage(&[]).unwrap_err();
    assert_eq!(e.code, "new_conflict");
    assert!(e.message.contains("a.txt"), "{}", e.message);
    assert_eq!(read(repo.path()).unwrap().conflicts.unwrap().len(), 1);

    repo.write("a.txt", b"both\n");
    assert!(ask(&read(repo.path()).unwrap()).is_none());
    stage(&[]).unwrap();
    assert!(read(repo.path()).unwrap().conflicts.unwrap().is_empty());
}

#[test]
fn a_conflict_the_user_agreed_to_is_staged() {
    let repo = Repo::new("conflict-agreed");
    repo.write("a.txt", b"base\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("a.txt", b"side\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-"]);
    repo.write("a.txt", b"main\n");
    repo.commit();
    let merged = std::process::Command::new("git")
        .current_dir(&repo.0)
        .args(["merge", "-q", "side"])
        .output()
        .unwrap();
    assert!(!merged.status.success(), "应当冲突");
    let a = || paths(&["a.txt"]);

    let stage =
        |files: Vec<String>, asked| Action::Move(Section::Unstaged, files, asked).run(repo.path());
    repo.write("other.txt", b"1\n");
    // 冲突文件被别的程序独占打开、读不出来：不相干的文件照样能暂存
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        let file = repo.0.join("a.txt");
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .unwrap();
        stage(paths(&["other.txt"]), Vec::new()).unwrap();
        assert_eq!(stage(a(), Vec::new()).unwrap_err().code, "new_conflict");
        drop(held);
    }

    // 框里列出的就是之后放行的：留着标记的、没读到的都在，清掉标记的不在
    let mut l = read(repo.path()).unwrap();
    assert_eq!(conflicted_among(&l, &a()), a());
    assert!(conflicted_among(&l, &paths(&["other.txt"])).is_empty());
    let asked = conflicted_among(&l, &a());
    l.conflicts = None;
    assert_eq!(conflicted_among(&l, &a()), a());
    repo.write("a.txt", b"both\n");
    assert!(conflicted_among(&read(repo.path()).unwrap(), &a()).is_empty());
    repo.write("a.txt", b"<<<<<<< a\n1\n=======\n2\n>>>>>>> b\n");

    stage(a(), asked).unwrap();
    assert!(read(repo.path()).unwrap().conflicts.unwrap().is_empty());
}

#[test]
fn the_first_commit_then_a_follow_up_with_only_what_is_staged() {
    let repo = Repo::new("commit");
    repo.write("a.txt", b"1\n");
    repo.git(&["add", "a.txt"]);
    let l = read(repo.path()).unwrap();
    assert!(!l.has_head);
    assert_eq!(commit_gate(l.facts(), false).blocked, None);
    assert!(
        commit_gate(l.facts(), true).blocked.is_some(),
        "没有可修改的提交"
    );
    commit(repo.path(), "首次提交\n\n- 带正文 \"引号\"", false).unwrap();
    assert_eq!(
        repo.read_git(&["log", "-1", "--format=%B"]),
        "首次提交\n\n- 带正文 \"引号\""
    );

    repo.write("a.txt", b"2\n");
    repo.write("b.txt", b"b\n");
    repo.git(&["add", "b.txt"]);
    commit(repo.path(), "-m 开头", false).unwrap();
    assert_eq!(repo.read_git(&["log", "-1", "--format=%s"]), "-m 开头");
    let l = read(repo.path()).unwrap();
    assert!(l.has_head);
    assert_eq!(files(&l, Section::Unstaged), ["a.txt"], "没暂存的不带走");
    assert!(files(&l, Section::Staged).is_empty());

    commit(repo.path(), "改说明", true).unwrap();
    assert_eq!(repo.read_git(&["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(repo.read_git(&["log", "-1", "--format=%s"]), "改说明");
}

#[test]
fn a_commit_that_fails_says_why() {
    let repo = Repo::new("commit-fail");
    repo.write("a.txt", b"1\n");
    repo.commit();
    let l = read(repo.path()).unwrap();
    assert!(commit_gate(l.facts(), false).note.is_some());
    let e = commit(repo.path(), "x", false).unwrap_err();
    assert!(e.message.contains("没有东西可提交"), "{}", e.message);

    repo.write("a.txt", b"2\n");
    repo.git(&["add", "a.txt"]);
    repo.write(
        ".git/hooks/pre-commit",
        b"#!/bin/sh\necho no way >&2\nexit 1\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let hook = repo.0.join(".git/hooks/pre-commit");
        std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let e = commit(repo.path(), "x", false).unwrap_err();
    assert!(e.message.contains("no way"), "{}", e.message);
    assert_eq!(repo.read_git(&["rev-list", "--count", "HEAD"]), "1");
}

#[test]
fn a_merge_is_finished_by_committing_once_its_conflict_is_staged() {
    let repo = Repo::new("commit-merge");
    repo.write("a.txt", b"base\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("a.txt", b"side\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-"]);
    repo.write("a.txt", b"main\n");
    repo.commit();
    let merged = std::process::Command::new("git")
        .current_dir(&repo.0)
        .args(["merge", "side"])
        .output()
        .unwrap();
    assert!(!merged.status.success(), "应当撞出冲突");
    let l = read(repo.path()).unwrap();
    let gate = commit_gate(l.facts(), false);
    assert_eq!(gate.label, "提交合并");
    assert!(gate.blocked.is_some_and(|b| b.contains("1 个冲突文件")));

    // 解决成与 HEAD 相同：Staged 是空的，仍要能收尾
    repo.write("a.txt", b"main\n");
    write_index(repo.path(), Section::Unstaged, &paths(&["a.txt"])).unwrap();
    let l = read(repo.path()).unwrap();
    assert!(files(&l, Section::Staged).is_empty());
    let gate = commit_gate(l.facts(), false);
    assert!(gate.blocked.is_none() && gate.note.is_some());
    commit(repo.path(), "合并 side", false).unwrap();
    assert_eq!(read(repo.path()).unwrap().state, "normal");
    let parents = repo.read_git(&["log", "-1", "--format=%P"]);
    assert_eq!(parents.split(' ').count(), 2);
}

#[test]
fn an_svn_working_copy_that_is_not_set_up_is_never_committed() {
    let repo = Repo::new("commit-svn");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.write("a.txt", b"2\n");
    repo.git(&["add", "a.txt"]);
    // 界面读完状态之后才变成 SVN 工作副本，也要拦住
    std::fs::create_dir(repo.0.join(".svn")).unwrap();
    let e = commit(repo.path(), "x", false).unwrap_err();
    assert!(e.message.contains("没有 jkk 的配置"), "{}", e.message);
    assert_eq!(repo.read_git(&["rev-list", "--count", "HEAD"]), "1");
}

/// 界面从选中到弹框的那几步。
fn question(repo: &Repo, section: Section, picked: &[String]) -> Discard {
    let l = read(repo.path()).unwrap();
    let files = discard_targets(picked, section, &l.status).unwrap();
    let plan = discard_plan(repo.path(), &files, section == Section::Staged).unwrap();
    describe_discard(files, plan, section, &l.status)
}

fn go(repo: &Repo, section: Section, d: &Discard) -> Result<(), GitError> {
    discard_files(repo.path(), section, &d.files, &d.plan)
}

fn exists(repo: &Repo, path: &str) -> bool {
    repo.0.join(path).exists()
}

fn text(repo: &Repo, path: &str) -> String {
    std::fs::read_to_string(repo.0.join(path)).unwrap()
}

#[test]
fn discarding_nothing_never_means_everything() {
    let repo = Repo::new("discard-empty");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.write("a.txt", b"2\n");
    repo.write("new.txt", b"n\n");
    discard_files(repo.path(), Section::Unstaged, &[], &Default::default()).unwrap();
    discard_files(repo.path(), Section::Staged, &[], &Default::default()).unwrap();
    assert_eq!(text(&repo, "a.txt"), "2\n");
    assert!(exists(&repo, "new.txt"));
}

#[test]
fn unstaged_discard_does_exactly_what_the_question_said() {
    let repo = Repo::new("discard-unstaged");
    for f in ["a[1].txt", "a1.txt", "both.txt"] {
        repo.write(f, b"base\n");
    }
    repo.commit();
    repo.write("both.txt", b"staged\n");
    repo.git(&["add", "both.txt"]);
    for f in ["a[1].txt", "a1.txt", "both.txt", "新 文件.txt", "keep.txt"] {
        repo.write(f, b"edited\n");
    }
    let picked = paths(&["a[1].txt", "both.txt", "新 文件.txt"]);
    let d = question(&repo, Section::Unstaged, &picked);
    let red = d.confirm.warning.clone().unwrap();
    assert!(red.contains("新 文件.txt") && !red.contains("both.txt"));
    go(&repo, Section::Unstaged, &d).unwrap();

    assert_eq!(text(&repo, "a[1].txt"), "base\n");
    assert_eq!(text(&repo, "both.txt"), "staged\n", "已暂存的那部分留着");
    assert!(!exists(&repo, "新 文件.txt"));
    // 没选的不动，方括号也不能当通配符
    assert_eq!(text(&repo, "a1.txt"), "edited\n");
    assert!(exists(&repo, "keep.txt"));
}

#[test]
fn staged_discard_deletes_new_files_and_the_question_says_so() {
    let repo = Repo::new("discard-staged");
    repo.write("a.txt", b"base\n");
    repo.write("old.txt", b"1\n2\n3\n4\n5\n");
    repo.commit();
    repo.write("a.txt", b"staged\n");
    repo.write("new.txt", b"n\n");
    repo.git(&["mv", "old.txt", "moved.txt"]);
    repo.git(&["add", "-A"]);
    repo.write("a.txt", b"edited again\n");
    let l = read(repo.path()).unwrap();
    let all = files(&l, Section::Staged);
    let d = question(&repo, Section::Staged, &all);
    assert!(d.confirm.message.contains("还有没暂存的内容"));
    let red = d.confirm.warning.clone().unwrap();
    go(&repo, Section::Staged, &d).unwrap();
    assert_eq!(text(&repo, "a.txt"), "base\n");
    // 从磁盘上消失的，都在红字里写过
    for gone in ["new.txt", "moved.txt"] {
        assert!(!exists(&repo, gone));
        assert!(red.contains(gone), "{gone}");
    }
    assert!(exists(&repo, "old.txt"));
    assert_eq!(repo.read_git(&["status", "--porcelain"]), "");
}

#[test]
fn a_discard_that_cannot_restore_does_not_go_on_to_delete() {
    let repo = Repo::new("discard-locked");
    repo.write("a.txt", b"base\n");
    repo.commit();
    repo.write("a.txt", b"edited\n");
    repo.write("new.txt", b"n\n");
    let d = question(&repo, Section::Unstaged, &paths(&["a.txt", "new.txt"]));
    // 别的 git 进程占着 index
    repo.write(".git/index.lock", b"");
    let e = go(&repo, Section::Unstaged, &d).unwrap_err();
    assert!(e.message.contains("未处理：new.txt"), "{}", e.message);
    assert!(exists(&repo, "new.txt"));
    assert_eq!(text(&repo, "a.txt"), "edited\n");
}

/// 恢复成功、随后删不掉：打开的文件不许别人删，是 Windows 的行为。
#[cfg(windows)]
#[test]
fn a_discard_that_stops_halfway_says_what_is_done_and_what_is_left() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let repo = Repo::new("discard-partial");
    repo.write("a.txt", b"base\n");
    repo.commit();
    repo.write("a.txt", b"edited\n");
    repo.write("new.txt", b"n\n");
    let d = question(&repo, Section::Unstaged, &paths(&["a.txt", "new.txt"]));
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // 只许别人读
        .open(repo.0.join("new.txt"))
        .unwrap();
    let e = go(&repo, Section::Unstaged, &d).unwrap_err();
    drop(held);
    assert!(e.message.contains("已完成：a.txt"), "{}", e.message);
    assert!(e.message.contains("未处理：new.txt"), "{}", e.message);
    assert_eq!(text(&repo, "a.txt"), "base\n");
    assert!(exists(&repo, "new.txt"));
}

#[test]
fn a_file_that_changed_kind_after_the_question_is_left_alone() {
    let repo = Repo::new("discard-changed");
    repo.write("a.txt", b"base\n");
    repo.commit();
    repo.write("a.txt", b"edited\n");
    let d = question(&repo, Section::Unstaged, &paths(&["a.txt"]));
    assert!(d.confirm.warning.is_none());
    // 框里说能恢复；这时在外面移出暂存区，它成了未跟踪文件
    repo.git(&["rm", "-q", "--cached", "a.txt"]);
    let e = go(&repo, Section::Unstaged, &d).unwrap_err();
    assert_eq!(e.code, "discard_changed");
    assert_eq!(text(&repo, "a.txt"), "edited\n");
}

#[test]
fn content_git_never_stored_is_announced_as_gone() {
    // 列表里是「修改」，暂存区里却没有它的内容
    let repo = Repo::new("discard-intent");
    repo.write("base.txt", b"base\n");
    repo.commit();
    repo.write("n.txt", b"NEW\n");
    repo.git(&["add", "-N", "n.txt"]);
    let d = question(&repo, Section::Unstaged, &paths(&["n.txt"]));
    assert!(d.confirm.warning.unwrap().contains("n.txt"));
}

#[test]
fn a_nested_repository_is_refused_not_ignored() {
    let repo = Repo::new("discard-nested");
    repo.write("base.txt", b"base\n");
    repo.commit();
    repo.git(&["init", "-q", "nested"]);
    repo.write("nested/x.txt", b"x\n");
    let l = read(repo.path()).unwrap();
    let picked = files(&l, Section::Unstaged);
    let why = discard_targets(&picked, Section::Unstaged, &l.status).unwrap_err();
    assert!(why.contains("独立的 git 仓库"), "{why}");
}

/// 框开着时别处放弃了合并、改做 cherry-pick，同一个文件又冲突：不能当成框里问的那次。
#[test]
fn a_confirmation_only_counts_for_the_conflict_it_asked_about() {
    let repo = Repo::new("asked");
    repo.write("img.bin", b"PNG\0base");
    repo.commit();
    repo.git(&["branch", "-M", "main"]);
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("img.bin", b"PNG\0side");
    repo.commit();
    repo.git(&["checkout", "-q", "main"]);
    repo.write("img.bin", b"PNG\0main");
    repo.commit();
    let stop = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&repo.0)
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
    };
    stop(&["merge", "side"]);
    let info = jkk_core::engine::conflicts::read_conflicts(repo.path()).unwrap();
    let asked = Asked {
        state: "merge",
        info: info[0].clone(),
    };
    asked.check(repo.path()).unwrap();
    repo.git(&["merge", "--abort"]);
    stop(&["cherry-pick", "side"]);
    let e = asked.check(repo.path()).unwrap_err();
    assert_eq!(e.code, "conflict_changed");
}

#[test]
fn amending_a_local_only_commit_keeps_it_local() {
    let svn = SvnRepo::new("amend-local");
    let repo = svn.wc.path();
    let draft = |local_only| Draft {
        subject: "x".into(),
        amend: true,
        local_only,
        ..Draft::default()
    };
    let marked = |d: &Draft| mark_local(repo, "x".into(), d).contains("Local-Only: true");
    svn.work("a2\n", "mine");
    assert!(!marked(&draft(None)));
    svn.work("a3\n", "patch\n\nlocal-only: TRUE");
    assert!(svn_head(repo).local_only);
    assert!(marked(&draft(None)));
    assert!(!marked(&draft(Some(false))), "明说了不要就去掉");
    let plain = |local_only| Draft {
        amend: false,
        ..draft(local_only)
    };
    assert!(!marked(&plain(None)), "新提交不跟着上一个走");
    assert!(marked(&plain(Some(true))));
    // 普通 git 仓库不加这个标记
    let git = Repo::new("amend-local-git");
    let text = mark_local(git.path(), "x".into(), &plain(Some(true)));
    assert_eq!(text, "x");
}

#[test]
fn the_baseline_commit_is_never_amended() {
    let svn = SvnRepo::new("amend-base");
    let repo = svn.wc.path();
    let head = || svn.wc.read_git(&["rev-parse", "HEAD"]);
    let before = head();
    assert!(read(repo).unwrap().head.on_baseline);
    let e = commit(repo, "x", true).unwrap_err();
    assert!(e.message.contains("基线"), "{}", e.message);
    assert_eq!(head(), before);
    svn.work("a2\n", "mine");
    assert!(!read(repo).unwrap().head.on_baseline);
    commit(repo, "renamed", true).unwrap();
}

#[test]
fn files_staged_after_the_question_are_asked_about_again() {
    let svn = SvnRepo::new("ask-again");
    svn.mate_commits("theirs");
    svn.update();
    let paths = |p: &[&str]| p.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    let b = paths(&["Code/B.cs"]);
    let ask = |staged: &[String], asked: &[String]| ask_first(svn.wc.path(), staged, asked, None);
    assert!(ask(&b, &[]).is_some());
    assert!(ask(&b, &b).is_none());
    // 多出来的是自己的文件：不再问
    assert!(ask(&paths(&["Code/A.cs", "Code/B.cs"]), &b).is_none());
    // 问的是别的文件，B 是后来才暂存的
    let a = paths(&["Code/A.cs"]);
    assert!(ask(&paths(&["Code/A.cs", "Code/B.cs"]), &a).is_some());
}
