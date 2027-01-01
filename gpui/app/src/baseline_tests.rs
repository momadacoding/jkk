//! 体检、重建基线、换行符迁移。真的 SVN 仓库、真的窗口。

use std::time::Duration;

use gpui_kit::{TestAppContext, VisualTestContext};
use jkk_core::engine::svn_config::BASELINE_BRANCH;
use jkk_core::engine::svn_journal::{self, Flow, Journal, Phase};
use jkk_core::engine::{svn_init, svn_lock};
use jkk_view::svn::Action;

use super::{
    auto_follow, banner, check, click, current, dialog_open, disk, notice, on_base, said, subjects,
    window, Config, View,
};
use crate::ops::Op;
use crate::svn_flow::SvnOp;
use crate::test_repo::SvnRepo;

fn base(svn: &SvnRepo) -> String {
    svn.wc.read_git(&["rev-parse", BASELINE_BRANCH])
}

/// 把基线改错：里面记的 A.cs 不是服务器上的内容，磁盘是对的。分支也停在它上面。
fn spoil(svn: &SvnRepo) {
    svn.wc.write("Code/A.cs", b"never on the server\n");
    svn.wc.git(&["commit", "-q", "-a", "--amend", "--no-edit"]);
    let head = format!("refs/heads/{BASELINE_BRANCH}");
    svn.wc.git(&["update-ref", &head, "HEAD"]);
    svn.wc.write("Code/A.cs", b"a1\n");
}

/// 核对一次，再等改动停下来。
fn settle(view: &View, cx: &mut VisualTestContext) {
    check(view, cx);
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
}

fn on_banner(view: &View, action: Action, cx: &mut VisualTestContext) {
    view.update_in(cx, |v, window, cx| v.on_svn(action, window, cx));
    cx.run_until_parked();
}

fn start_check(view: &View, cx: &mut VisualTestContext) {
    on_banner(view, Action::Check, cx);
}

fn row(view: &View, cx: &VisualTestContext) -> Option<(String, bool, bool)> {
    view.read_with(cx, |v, _| v.check_row())
}

/// 从提醒到修好：git 说改了、SVN 说没改 → 体检 → 重建，磁盘和分支都不动。
#[gpui_kit::test]
fn a_wrong_baseline_is_noticed_checked_and_rebuilt(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-wrong");
    spoil(&svn);
    let head = svn.wc.read_git(&["rev-parse", "HEAD"]);
    let old = base(&svn);
    let _config = Config::opened("base-wrong", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    // 改动还没停下来，先不查
    assert_eq!(banner(&view, cx), None);
    settle(&view, cx);
    assert!(banner(&view, cx).unwrap().contains("有 1 个文件"));
    click("svn-check", cx);
    assert!(dialog_open(cx));
    click("check-rebuild", cx);
    assert_eq!(base(&svn), old, "先问一声");
    click("confirm-ok", cx);
    assert_eq!(notice(&view, cx), None);
    assert!(said(&view, cx)[0].contains("基线已重建"));
    assert_ne!(base(&svn), old);
    let recorded = format!("{BASELINE_BRANCH}:Code/A.cs");
    assert_eq!(svn.wc.read_git(&["show", &recorded]).trim(), "a1");
    assert_eq!(svn.wc.read_git(&["rev-parse", "HEAD"]), head);
    assert_eq!(disk(&svn, "Code/A.cs"), "a1\n");
    // 锁放开了，看过的结论也不留着
    assert!(!svn_lock::is_held(svn.wc.path()));
    assert_eq!(row(&view, cx), None);
    settle(&view, cx);
    assert!(banner(&view, cx).unwrap().contains("落后 SVN 基线"));
}

/// 自己正在改的文件不是症状；基线没问题时体检说没问题。
#[gpui_kit::test]
fn ordinary_edits_raise_nothing_and_a_good_baseline_passes(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-good");
    svn.wc.write("Code/A.cs", b"editing\n");
    let _config = Config::opened("base-good", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    settle(&view, cx);
    assert_eq!(banner(&view, cx), None);
    click("svn-menu", cx);
    start_check(&view, cx);
    assert!(dialog_open(cx));
    click("check-close", cx);
    assert!(!dialog_open(cx));
    // 看过了就不留
    assert_eq!(row(&view, cx), None);
}

/// 放到后台：框收起，结果留在顶部，点「查看」再打开。
#[gpui_kit::test]
fn a_check_sent_to_the_background_leaves_its_result(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-back");
    spoil(&svn);
    let _config = Config::opened("base-back", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update_in(cx, |v, window, cx| {
        v.start_check(window, cx);
        // 还没跑完就关掉
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    });
    cx.run_until_parked();
    assert!(!dialog_open(cx));
    let (title, warn, running) = row(&view, cx).unwrap();
    assert!(title.contains("不符"), "{title}");
    assert!(warn && !running);
    // 不动基线的操作做完，结果还在
    view.update(cx, |v, cx| {
        v.start(Op::Svn(SvnOp::LeavePatches(Vec::new())), cx);
    });
    cx.run_until_parked();
    check(&view, cx);
    assert!(row(&view, cx).is_some());
    click("check-open", cx);
    assert!(dialog_open(cx));
    assert_eq!(row(&view, cx), None);
    click("check-close", cx);
    assert_eq!(row(&view, cx), None);
}

/// 服务器连不上：说没核对成，不说基线有问题，也不劝人重建。
#[gpui_kit::test]
fn being_offline_is_not_a_wrong_baseline(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-offline");
    svn.unplug();
    let _config = Config::opened("base-offline", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update_in(cx, |v, window, cx| {
        v.start_check(window, cx);
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    });
    cx.run_until_parked();
    let (title, warn, _) = row(&view, cx).unwrap();
    assert!(!title.contains("不符"), "{title}");
    assert!(warn);
    click("check-dismiss", cx);
    assert_eq!(row(&view, cx), None);
}

/// 刚在 TortoiseSVN 里更新过、界面还不知道就点了体检：该跟进，不是基线记错了。
#[gpui_kit::test]
fn an_update_nobody_noticed_yet_is_not_a_wrong_baseline(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-stale");
    let _config = Config::opened("base-stale", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    svn.mate_commits("theirs");
    svn.update();
    view.update_in(cx, |v, window, cx| {
        v.start_check(window, cx);
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(row(&view, cx).unwrap().0, "没能完成体检");
}

/// 接连存盘：查找一次只跑一个，查到的不会因为又存了一次就丢掉。
#[gpui_kit::test]
fn saving_again_and_again_does_not_pile_up_searches(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-busy");
    spoil(&svn);
    let _config = Config::opened("base-busy", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, _| v.svn_state.finding = true);
    settle(&view, cx);
    // 前一个还没完：只记下，不再开一个
    view.read_with(cx, |v, _| assert!(v.svn_state.find_again));
    assert_eq!(banner(&view, cx), None);
    view.update(cx, |v, cx| {
        v.svn_state.finding = false;
        v.svn_state.find_again = false;
        v.look_for_mismatch(cx);
    });
    settle(&view, cx);
    assert!(banner(&view, cx).is_some());
}

/// 体检看不出来的差异：查过没问题的那组文件不再提醒，换了一组照样提醒。
#[gpui_kit::test]
fn files_that_passed_are_not_brought_up_again(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-cleared");
    spoil(&svn);
    let at = base(&svn);
    let _config = Config::opened("base-cleared", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, _| {
        v.svn_state.cleared = Some((Some(at.clone()), vec!["Code/A.cs".into()]));
    });
    settle(&view, cx);
    assert_eq!(banner(&view, cx), None);
    view.update(cx, |v, _| {
        v.svn_state.cleared = Some((Some(at), vec!["Code/B.cs".into()]));
    });
    settle(&view, cx);
    assert!(banner(&view, cx).is_some());
    // 同一组文件，但那是在另一条基线上查的
    view.update(cx, |v, _| {
        v.svn_state.cleared = Some((Some("older".into()), vec!["Code/A.cs".into()]));
        v.svn_state.facts.mismatch = None;
    });
    settle(&view, cx);
    assert!(banner(&view, cx).is_some());
}

/// 基线分支被删了：横幅上直接能重建，提交还在，接得回原来的历史。
#[gpui_kit::test]
fn a_missing_baseline_is_recorded_again(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-gone");
    svn.work("a1\nmine\n", "mine");
    let refname = format!("refs/heads/{BASELINE_BRANCH}");
    svn.wc.git(&["update-ref", "-d", &refname]);
    let _config = Config::opened("base-gone", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    assert!(banner(&view, cx).unwrap().contains("不见了"));
    // 没有基线，没什么可体检的
    start_check(&view, cx);
    assert!(!dialog_open(cx));
    assert!(notice(&view, cx).unwrap().contains("svn/base"));
    click("svn-rebuild", cx);
    click("confirm-ok", cx);
    assert!(said(&view, cx)[0].contains("基线已重建"));
    check(&view, cx);
    assert_eq!(disk(&svn, "Code/A.cs"), "a1\nmine\n");
    let base = svn.wc.read_git(&["merge-base", "HEAD", BASELINE_BRANCH]);
    assert!(!base.is_empty());
    assert!(subjects(&svn).contains("mine"));
}

/// 旧行尾设置下录的仓库：迁移之后分支跟着新基线，磁盘一个字节不动，原来的规则有备份。
#[gpui_kit::test]
fn old_line_endings_are_migrated(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-eol");
    let rules = svn.wc.0.join(".git/info/attributes");
    std::fs::write(&rules, "*.txt text\n").unwrap();
    let old = base(&svn);
    let _config = Config::opened("base-eol", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    assert!(banner(&view, cx).unwrap().contains("行尾"));
    click("svn-migrate", cx);
    assert_eq!(base(&svn), old, "先问一声");
    click("confirm-ok", cx);
    assert_eq!(notice(&view, cx), None);
    check(&view, cx);
    assert_eq!(banner(&view, cx), None);
    assert!(!svn_init::eol_status(svn.wc.path()).unwrap().needs_migration);
    assert_ne!(base(&svn), old);
    assert!(on_base(&svn));
    assert_eq!(disk(&svn, "Code/A.cs"), "a1\n");
    assert_eq!(svn.wc.read_git(&["status", "--porcelain"]), "");
    let kept = std::fs::read_to_string(svn.wc.0.join(".git/info/attributes.bak")).unwrap();
    assert_eq!(kept, "*.txt text\n");
}

/// 有自己的提交时引擎不迁移：说清原因，什么都没动。
#[gpui_kit::test]
fn a_refused_migration_changes_nothing(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-eol-no");
    svn.work("a1\nmine\n", "mine");
    let rules = svn.wc.0.join(".git/info/attributes");
    std::fs::remove_file(&rules).unwrap();
    let old = base(&svn);
    let _config = Config::opened("base-eol-no", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    on_banner(&view, Action::MigrateEol, cx);
    click("confirm-ok", cx);
    assert!(notice(&view, cx).unwrap().contains("没有重建基线"));
    assert_eq!(base(&svn), old);
    assert!(!rules.exists());
    assert!(!svn_lock::is_held(svn.wc.path()));
}

/// 确认框开着时，别处的更新停在了半路：基线正被它依赖着，不能动。
#[gpui_kit::test]
fn an_unfinished_sync_keeps_the_baseline_where_it_is(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-held");
    let old = base(&svn);
    let _config = Config::opened("base-held", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    on_banner(&view, Action::Rebuild, cx);
    let journal = Journal {
        opid: "op".into(),
        flow: Flow::SyncIn,
        phase: Phase::Stashed,
        started_at: 1,
        ..Journal::default()
    };
    svn_journal::write(svn.wc.path(), &journal).unwrap();
    click("confirm-ok", cx);
    assert!(notice(&view, cx).unwrap().contains("还没有收尾"));
    assert_eq!(base(&svn), old);
    // 体检也不行：基线停在中间
    check(&view, cx);
    start_check(&view, cx);
    assert!(!dialog_open(cx));
}

/// 迁移到一半不能退出；别的操作在跑时不开始体检。
#[gpui_kit::test]
fn migrating_keeps_the_app_open_and_a_check_waits(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("base-quit");
    let _config = Config::opened("base-quit", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, _| v.pretend_running(true));
    start_check(&view, cx);
    assert!(!dialog_open(cx));
    assert!(notice(&view, cx).unwrap().contains("等它结束再体检"));
    // 跟进断在中间，下次能接着做，不拦
    assert!(shell.update(cx, |s, cx| s.may_quit(cx)));
    view.update(cx, |v, _| {
        v.pretend_running(false);
        v.pretend(Op::Svn(SvnOp::MigrateEol));
    });
    assert!(!shell.update(cx, |s, cx| s.may_quit(cx)));
}
