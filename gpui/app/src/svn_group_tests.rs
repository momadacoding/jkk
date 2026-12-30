//! 按组提交：真的 SVN 仓库、真的窗口，点按钮看结果。

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jkk_core::engine::svn_follow::follow_with_sync;
use jkk_core::engine::svn_group_commit::{
    group_candidates, preview_group_commit, run_group_commit_probed, GroupStep,
};
use jkk_core::engine::svn_sync_in::new_opid;
use jkk_core::engine::{svn_journal, svn_lock};
use jkk_view::svn::group_commit::expect;

use super::{
    auto_follow, banner, check, click, current, dialog_open, disk, notice, on_base, said, subjects,
    window, Config, View,
};
use crate::group_dialog::{GroupDialog, Shown};
use crate::ops::Op;
use crate::svn_flow::SvnOp;
use crate::test_repo::SvnRepo;

const BASE: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
/// 只有 a 组、两组都有
const ONLY_A: &str = "1a\n2\n3\n4\n5\n6\n7\n8\n9\n";
const BOTH: &str = "1a\n2\n3\n4\n5\n6\n7\n8\n9b\n";

/// 同一个文件，两组各改一处。
fn two_groups(name: &str) -> SvnRepo {
    let svn = SvnRepo::new(name);
    svn.mate_writes("Code/A.cs", BASE);
    svn.update();
    follow_with_sync(svn.wc.path(), &new_opid()).unwrap();
    svn.work(ONLY_A, "[a] top");
    svn.work(BOTH, "[b] bottom");
    svn
}

fn dialog(view: &View, cx: &VisualTestContext) -> Entity<GroupDialog> {
    let group = view.read_with(cx, |v, _| v.svn_state.group.clone());
    group.and_then(|g| g.upgrade()).unwrap()
}

fn shown(view: &View, cx: &VisualTestContext) -> Shown {
    dialog(view, cx).read_with(cx, |d, cx| d.shown(cx))
}

fn on_server(svn: &SvnRepo) -> String {
    svn.server("Code/A.cs")
}

/// 只交一组：服务器上只有它的改动，别的组还在磁盘和分支上，分支跟上了。
#[gpui_kit::test]
fn only_the_chosen_group_goes_to_the_server(cx: &mut TestAppContext) {
    let svn = two_groups("group-one");
    let _config = Config::opened("group-one", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-group", cx);
    // 最近动过的组在前
    let s = shown(&view, cx);
    assert_eq!((s.group.as_str(), s.message.as_str()), ("b", "[b] bottom"));
    click(("group", 1usize), cx);
    let s = shown(&view, cx);
    assert_eq!((s.group.as_str(), s.message.as_str()), ("a", "[a] top"));
    assert_eq!((s.blocked, s.error), (None, None));
    click("group-ok", cx);

    assert!(!dialog_open(cx));
    assert_eq!(notice(&view, cx), None);
    assert_eq!(said(&view, cx), ["已提交 r3（1 个文件），跟进完成"]);
    // 刚交的那一版在图上看得到
    let newest = view.read_with(cx, |v, _| v.svn.page.as_ref().unwrap().revs[0].rev);
    assert_eq!(newest, 3);
    assert_eq!(on_server(&svn), ONLY_A);
    assert_eq!(disk(&svn, "Code/A.cs"), BOTH);
    assert!(on_base(&svn));
    assert_eq!(subjects(&svn), "[b] bottom");
    assert_eq!(svn.wc.read_git(&["status", "--porcelain"]), "");
    assert_eq!(banner(&view, cx), None);
}

/// 从提交的右键菜单来：先选它那一组。改过的说明不被覆盖，换组才换。
#[gpui_kit::test]
fn ticks_change_the_message_until_it_is_edited(cx: &mut TestAppContext) {
    let svn = two_groups("group-ticks");
    svn.work(&BOTH.replace('5', "5a"), "[a] middle");
    let _config = Config::opened("group-ticks", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let open = |group: &str, cx: &mut VisualTestContext| {
        let group = Some(group.to_string());
        view.update_in(cx, |v, window, cx| v.open_group_commit(group, window, cx));
        cx.run_until_parked();
    };
    open("b", cx);
    assert_eq!(shown(&view, cx).group, "b");
    click("group-cancel", cx);
    assert!(!dialog_open(cx));

    open("a", cx);
    assert_eq!(shown(&view, cx).message, "[a]\n- top\n- middle");
    click(("group-commit", 1usize), cx);
    assert_eq!(shown(&view, cx).message, "[a] top");
    click(("group-commit", 0usize), cx);
    assert_eq!(shown(&view, cx).blocked.unwrap(), "至少选一个提交");
    click(("group-commit", 0usize), cx);
    dialog(&view, cx).update_in(cx, |d, window, cx| d.write("mine", window, cx));
    click(("group-commit", 1usize), cx);
    assert_eq!(shown(&view, cx).message, "mine");
    click(("group", 1usize), cx);
    assert_eq!(shown(&view, cx).message, "[b] bottom");
    click("group-cancel", cx);

    // 那一组在这条分支上没有：让用户自己选，不替他换
    open("gone", cx);
    let s = shown(&view, cx);
    assert_eq!(s.group, "");
    assert!(s.error.unwrap().contains("gone"));
    click(("group", 1usize), cx);
    assert_eq!(shown(&view, cx).message, "[b] bottom");
}

/// 选着的那一组在别处提交掉了：跟进之后不换成别的组，提交按钮也点不动。
#[gpui_kit::test]
fn a_group_that_went_away_is_not_swapped_for_another(cx: &mut TestAppContext) {
    let svn = two_groups("group-away");
    let _config = Config::opened("group-away", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    svn.mate_writes("Code/A.cs", ONLY_A);
    svn.update();
    check(&view, cx);
    click("svn-group", cx);
    click(("group", 1usize), cx);
    assert_eq!(shown(&view, cx).group, "a");
    click("group-follow", cx);
    let s = shown(&view, cx);
    assert_eq!(s.group, "");
    assert!(s.error.unwrap().contains("「a」"));
    dialog(&view, cx).update(cx, |d, cx| d.commit(cx));
    cx.run_until_parked();
    assert_eq!(on_server(&svn), ONLY_A);
    assert!(dialog_open(cx));
}

/// 正在重读候选时改勾选：重读不能被冲掉，否则一直停在旧的提交号上。
#[gpui_kit::test]
fn a_tick_during_the_reread_does_not_cancel_it(cx: &mut TestAppContext) {
    let svn = two_groups("group-reread");
    svn.work(&BOTH.replace('5', "5a"), "[a] middle");
    let _config = Config::opened("group-reread", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-group", cx);
    // 提交号全换掉
    svn.wc.git(&[
        "commit",
        "-q",
        "--amend",
        "--no-edit",
        "--date=2001-01-01T00:00:00",
    ]);
    dialog(&view, cx).update_in(cx, |d, window, cx| {
        d.again(None, cx);
        d.toggle_nth(0, window, cx);
    });
    cx.run_until_parked();
    let s = shown(&view, cx);
    assert_eq!((s.blocked, s.message.as_str()), (None, "[a] middle"));
    let head = svn.wc.read_git(&["rev-parse", "HEAD"]);
    dialog(&view, cx).read_with(cx, |d, _| assert!(d.knows(head.trim())));
}

/// 有别的操作在跑时从右键菜单来：不打开，说原因。
#[gpui_kit::test]
fn the_dialog_does_not_open_while_something_else_runs(cx: &mut TestAppContext) {
    let svn = two_groups("group-busy");
    let _config = Config::opened("group-busy", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update_in(cx, |v, window, cx| {
        v.start(Op::Svn(SvnOp::Follow), cx);
        v.open_group_commit(Some("a".to_string()), window, cx);
        assert!(v.notice.as_ref().unwrap().text.contains("等它结束"));
    });
    cx.run_until_parked();
    assert!(!dialog_open(cx));
}

/// 在 TortoiseSVN 里更新过、还没跟进：在框里先跟进，去掉的勾还在，接着就能提交。
#[gpui_kit::test]
fn following_from_the_dialog_keeps_what_was_picked(cx: &mut TestAppContext) {
    let svn = two_groups("group-follow");
    svn.work(&BOTH.replace('5', "5a"), "[a] middle");
    let _config = Config::opened("group-follow", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    // 同事改的是同一个文件里没撞上的一行
    svn.mate_writes("Code/A.cs", &BASE.replace('3', "3m"));
    svn.update();
    check(&view, cx);
    click("svn-group", cx);
    click(("group-commit", 1usize), cx);
    assert!(shown(&view, cx).blocked.unwrap().contains("检查"));
    click("group-follow", cx);
    assert!(dialog_open(cx) && on_base(&svn));
    let s = shown(&view, cx);
    assert_eq!((s.blocked, s.message.as_str()), (None, "[a] top"));
    click("group-ok", cx);
    assert!(!dialog_open(cx));
    assert_eq!(on_server(&svn), ONLY_A.replace('3', "3m"));
    assert_eq!(subjects(&svn), "[a] middle\n[b] bottom");
}

/// 检查过之后又变了：什么都不提交，框留着说原因，重新检查。
#[gpui_kit::test]
fn a_change_after_the_check_stops_the_commit(cx: &mut TestAppContext) {
    let svn = two_groups("group-changed");
    let _config = Config::opened("group-changed", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-group", cx);
    assert_eq!(shown(&view, cx).blocked, None);
    let dirty = format!("{BOTH}more\n");
    svn.wc.write("Code/A.cs", dirty.as_bytes());
    click("group-ok", cx);
    assert!(dialog_open(cx));
    let s = shown(&view, cx);
    assert!(s.error.is_some() && s.blocked.unwrap().contains("检查"));
    // 说在框里，不在它挡着的窗口上
    assert_eq!(notice(&view, cx), None);
    assert_eq!(on_server(&svn), BASE);
    assert_eq!(disk(&svn, "Code/A.cs"), dirty);
}

/// 服务器的钩子拒绝：原话说出来，磁盘和分支都是原样。
#[cfg(windows)]
#[gpui_kit::test]
fn a_refused_commit_leaves_everything_as_it_was(cx: &mut TestAppContext) {
    let svn = two_groups("group-refused");
    svn.refuse_commits();
    let head = svn.wc.read_git(&["rev-parse", "HEAD"]);
    let _config = Config::opened("group-refused", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-group", cx);
    click("group-ok", cx);
    // 按组提交的框换成了结果
    assert!(view.read_with(cx, |v, _| v.svn_state.group.is_none()));
    assert!(dialog_open(cx));
    assert_eq!(said(&view, cx), ["SVN 拒绝了这次提交"]);
    assert!(view.read_with(cx, |v, _| v.activity.last_failed()));
    assert_eq!(on_server(&svn), BASE);
    assert_eq!(disk(&svn, "Code/A.cs"), BOTH);
    assert_eq!(svn.wc.read_git(&["rev-parse", "HEAD"]), head);
    assert_eq!(banner(&view, cx), None);
}

/// Ctrl+Enter 提交；提交发出去之后按 Esc 关不掉，那会让人以为取消了。
#[gpui_kit::test]
fn the_keyboard_commits_and_cannot_dismiss_a_running_commit(cx: &mut TestAppContext) {
    let svn = two_groups("group-keys");
    let _config = Config::opened("group-keys", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-group", cx);
    dialog(&view, cx).update_in(cx, |d, window, cx| d.focus_message(window, cx));
    dialog(&view, cx).update(cx, |d, cx| d.pretend_committing(true, cx));
    cx.simulate_keystrokes("escape");
    assert!(dialog_open(cx));
    dialog(&view, cx).update(cx, |d, cx| d.pretend_committing(false, cx));
    cx.simulate_keystrokes("escape");
    assert!(!dialog_open(cx));
    assert_eq!(on_server(&svn), BASE);

    click("svn-group", cx);
    click(("group", 1usize), cx);
    dialog(&view, cx).update_in(cx, |d, window, cx| d.focus_message(window, cx));
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    assert!(!dialog_open(cx));
    assert_eq!(on_server(&svn), ONLY_A);
}

/// 走到 `step` 时程序没了。
fn crash_at(svn: &SvnRepo, step: GroupStep) {
    let repo = svn.wc.path();
    let a = group_candidates(repo).unwrap()[0].oid.clone();
    let p = preview_group_commit(repo, std::slice::from_ref(&a)).unwrap();
    let e = expect(vec![a], &p, "[a] top".to_string(), false);
    let probe = |at: GroupStep, _: &str| assert!(at != step, "模拟崩溃");
    let run = std::panic::AssertUnwindSafe(|| run_group_commit_probed(repo, &e, &probe));
    assert!(std::panic::catch_unwind(run).is_err());
    assert!(!svn_lock::is_held(repo));
    assert!(svn_journal::read(repo).unwrap().is_some());
}

/// 提交发出之前断了：恢复之后什么都没提交，磁盘上两组都在。
#[gpui_kit::test]
fn restoring_before_the_commit_was_sent_puts_the_files_back(cx: &mut TestAppContext) {
    let svn = two_groups("group-before");
    crash_at(&svn, GroupStep::Written);
    assert_eq!(disk(&svn, "Code/A.cs"), ONLY_A);
    let _config = Config::opened("group-before", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    assert!(banner(&view, cx).unwrap().contains("按组提交"));
    click("svn-continue", cx);
    assert!(dialog_open(cx));
    assert_eq!(disk(&svn, "Code/A.cs"), BOTH);
    assert_eq!(on_server(&svn), BASE);
    assert_eq!(banner(&view, cx), None);
    assert_eq!(subjects(&svn), "[b] bottom\n[a] top");
}

/// 已经到了服务器才断：恢复之后不会再交一次，接着跟进。
#[gpui_kit::test]
fn restoring_after_the_commit_went_through_follows(cx: &mut TestAppContext) {
    let svn = two_groups("group-after");
    crash_at(&svn, GroupStep::Committed);
    let _config = Config::opened("group-after", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-continue", cx);
    assert_eq!(said(&view, cx), ["已提交 r3（1 个文件），跟进完成"]);
    assert_eq!(on_server(&svn), ONLY_A);
    assert_eq!(disk(&svn, "Code/A.cs"), BOTH);
    assert_eq!(subjects(&svn), "[b] bottom");
    assert_eq!(banner(&view, cx), None);
}
