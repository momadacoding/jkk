//! 「仅本地」：加减标记、拆分、放回补丁。真的 SVN 仓库、真的窗口。

use gpui_kit::{TestAppContext, VisualTestContext};
use jkk_core::engine::graph::CommitNode;
use jkk_view::refs::commit_menu::CommitAction;

use super::{
    auto_follow, check, click, current, dialog_open, disk, notice, said, subjects, window, Config,
    View,
};
use crate::test_repo::SvnRepo;
use crate::Load;

const MARK: &str = "Local-Only: true";

fn messages(svn: &SvnRepo) -> String {
    svn.wc.read_git(&["log", "--format=%B", "svn/base..HEAD"])
}

fn tree(svn: &SvnRepo) -> String {
    svn.wc.read_git(&["rev-parse", "HEAD^{tree}"])
}

/// 图上说明是 `subject` 的那个提交，在它的右键菜单里点一项。
fn act(view: &View, subject: &str, action: CommitAction, cx: &mut VisualTestContext) {
    view.update_in(cx, |v, window, cx| {
        let Load::Loaded(model) = &v.load else {
            panic!("图还没读出来");
        };
        let mut all = model.commits.iter();
        let commit: CommitNode = all
            .find(|c| c.message.lines().next() == Some(subject))
            .unwrap()
            .clone();
        v.on_commit(action, &commit, window, cx);
    });
    cx.run_until_parked();
}

/// 标上再取消：说明里多一行又没了，内容和工作区不动，选中的还是它，不是最新的提交。
#[gpui_kit::test]
fn a_mark_can_be_added_and_taken_off(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("mark");
    svn.work("a1\nmine\n", "note");
    svn.work("a1\nmine\nmore\n", "later");
    svn.wc.write("Code/A.cs", b"a1\nmine\nmore\nediting\n");
    let before = tree(&svn);
    let _config = Config::opened("mark", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    act(&view, "note", CommitAction::LocalOnlyOn, cx);
    assert!(!messages(&svn).contains(MARK), "先问一声");
    click("confirm-ok", cx);
    assert_eq!(notice(&view, cx), None);
    assert_eq!(messages(&svn).trim(), format!("later\n\nnote\n\n{MARK}"));
    let marked = svn.wc.read_git(&["rev-parse", "HEAD~1"]);
    assert_eq!(
        view.read_with(cx, |v, _| v.selected.clone()).as_deref(),
        Some(marked.trim())
    );
    act(&view, "note", CommitAction::LocalOnlyOff, cx);
    click("confirm-ok", cx);
    assert!(!messages(&svn).contains(MARK));
    assert_eq!(tree(&svn), before);
    assert_eq!(disk(&svn, "Code/A.cs"), "a1\nmine\nmore\nediting\n");
}

/// 确认框开着时在别处切走了：那条分支上也有这个提交，但两条都不能动。
#[gpui_kit::test]
fn switching_away_while_asked_changes_nothing(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("mark-switch");
    let head = svn.work("a1\nmine\n", "note");
    svn.wc.git(&["branch", "old"]);
    let _config = Config::opened("mark-switch", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    act(&view, "note", CommitAction::LocalOnlyOn, cx);
    svn.wc.git(&["checkout", "-q", "old"]);
    click("confirm-ok", cx);
    assert!(notice(&view, cx).unwrap().contains("现在是 old"));
    assert_eq!(svn.wc.read_git(&["rev-parse", "old"]), head);
}

/// 点「放回」之前文件又改了：不盖掉，最近操作里也不算做成了。
#[gpui_kit::test]
fn a_patch_that_cannot_go_back_is_not_logged_as_done(cx: &mut TestAppContext) {
    let svn = without_the_patch("patch-skip");
    let _config = Config::opened("patch-skip", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    click("svn-follow", cx);
    if dialog_open(cx) {
        click("sheet-close", cx);
    }
    check(&view, cx);
    svn.wc.write("Code/A.cs", b"mine now\n");
    click("svn-restore", cx);
    assert_eq!(disk(&svn, "Code/A.cs"), "mine now\n");
    assert!(view.read_with(cx, |v, _| v.activity.last_failed()));
}

/// 别的分支上也有这个提交：说一声它没跟着改。
#[gpui_kit::test]
fn a_branch_that_keeps_the_old_commit_is_mentioned(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("mark-other");
    svn.work("a1\nmine\n", "note");
    svn.wc.git(&["branch", "old"]);
    let _config = Config::opened("mark-other", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    act(&view, "note", CommitAction::LocalOnlyOn, cx);
    click("confirm-ok", cx);
    assert_eq!(said(&view, cx), ["别的分支没有跟着改"]);
}

/// 勾一个文件拆出来：它成了前面的普通提交，其余的留在「仅本地」里，合起来内容不变。
#[gpui_kit::test]
fn some_files_can_be_split_out(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("split");
    for file in ["Code/B.cs", "Code/C.cs", "Code/D.cs"] {
        svn.wc.write(file, b"x\n");
        svn.wc.git(&["add", file]);
    }
    svn.wc.git(&["commit", "-q", "-m", "note", "-m", MARK]);
    let before = tree(&svn);
    let _config = Config::opened("split", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    act(&view, "note", CommitAction::LocalOnlySplit, cx);
    // 一个都没勾，点不动
    click("split-ok", cx);
    assert!(dialog_open(cx));
    click(("split-file", 1usize), cx);
    // 别的操作还在跑：框留着，勾的也还在
    let before_split = svn.wc.read_git(&["rev-parse", "HEAD"]);
    view.update(cx, |v, _| v.pretend_running(true));
    click("split-ok", cx);
    assert!(dialog_open(cx));
    assert_eq!(svn.wc.read_git(&["rev-parse", "HEAD"]), before_split);
    view.update(cx, |v, _| v.pretend_running(false));
    click("split-ok", cx);
    assert!(!dialog_open(cx));
    assert_eq!(notice(&view, cx), None);
    assert_eq!(messages(&svn).trim(), format!("note\n\n{MARK}\n\nnote"));
    let first = svn
        .wc
        .read_git(&["show", "--format=", "--name-only", "HEAD~1"]);
    assert_eq!(first.trim(), "Code/C.cs");
    assert_eq!(tree(&svn), before);
}

/// 只改了一个文件的没法拆：不开框，直接说。
#[gpui_kit::test]
fn a_commit_with_one_file_cannot_be_split(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("split-one");
    svn.work("a1\nmine\n", &format!("note\n\n{MARK}"));
    let _config = Config::opened("split-one", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    act(&view, "note", CommitAction::LocalOnlySplit, cx);
    assert!(!dialog_open(cx));
    assert!(notice(&view, cx).unwrap().contains("只改了一个文件"));
}

const PATCHED: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\npatch\n";
const THEIRS: &str = "1m\n2\n3\n4\n5\n6\n7\n8\n9\n";

/// 用户在磁盘上去掉了「仅本地」的补丁，接着同事改了同一个文件、用户更新并跟进：
/// 分支上补丁还在，磁盘上没有。
fn without_the_patch(name: &str) -> SvnRepo {
    let svn = SvnRepo::new(name);
    let base = PATCHED.replace("patch\n", "");
    svn.mate_writes("Code/A.cs", &base);
    svn.update();
    jkk_core::engine::svn_follow::follow_with_sync(
        svn.wc.path(),
        &jkk_core::engine::svn_sync_in::new_opid(),
    )
    .unwrap();
    svn.work(PATCHED, &format!("note\n\n{MARK}"));
    svn.wc.write("Code/A.cs", base.as_bytes());
    svn.mate_writes("Code/A.cs", THEIRS);
    svn.update();
    svn
}

/// 顶部有一行提醒，点「放回」补丁就写回磁盘，那一行随之消失。
#[gpui_kit::test]
fn a_missing_patch_is_put_back(cx: &mut TestAppContext) {
    let svn = without_the_patch("patch");
    let _config = Config::opened("patch", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    click("svn-follow", cx);
    if dialog_open(cx) {
        click("sheet-close", cx);
    }
    check(&view, cx);
    assert_eq!(disk(&svn, "Code/A.cs"), THEIRS);
    click("svn-missing", cx);
    assert!(dialog_open(cx));
    click("sheet-close", cx);
    click("svn-restore", cx);
    assert_eq!(disk(&svn, "Code/A.cs"), format!("{THEIRS}patch\n"));
    assert_eq!(svn.wc.read_git(&["status", "--porcelain"]), "");
    assert!(view.read_with(cx, |v, _| v.svn_state.missing.is_empty()));
    assert!(said(&view, cx).contains(&"已放回 1 个文件的「仅本地」补丁".to_string()));
}

/// 点「不放回」：磁盘不动，也不再提醒。
#[gpui_kit::test]
fn a_patch_left_out_on_purpose_is_not_mentioned_again(cx: &mut TestAppContext) {
    let svn = without_the_patch("patch-leave");
    let _config = Config::opened("patch-leave", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    click("svn-follow", cx);
    if dialog_open(cx) {
        click("sheet-close", cx);
    }
    check(&view, cx);
    click("svn-leave", cx);
    check(&view, cx);
    assert!(view.read_with(cx, |v, _| v.svn_state.missing.is_empty()));
    assert_eq!(disk(&svn, "Code/A.cs"), THEIRS);
    assert_eq!(subjects(&svn), "note");
}
