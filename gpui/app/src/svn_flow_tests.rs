//! 跟进和更新：真的 SVN 仓库、真的窗口，点按钮看结果。

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};
use jkk_core::engine::app_settings::{self, AppSettings};
use jkk_core::engine::svn_journal;

use jkk_view::graph::standing::Standing;

use super::{current, dialog_open, window, Config};
use crate::checkout::Target;
use crate::ops::Op;
use crate::svn_flow::SvnOp;
use crate::test_repo::SvnRepo;
use crate::{prefs_file, JkkWindow};

#[path = "baseline_tests.rs"]
mod baseline;

#[path = "svn_config_tests.rs"]
mod config;

#[path = "svn_group_tests.rs"]
mod group;

#[path = "svn_local_only_tests.rs"]
mod local_only;

#[path = "setup_tests.rs"]
mod setup;

pub fn auto_follow(on: bool) {
    let settings = AppSettings {
        svn_auto_follow: on,
        ..AppSettings::default()
    };
    app_settings::save_to(&prefs_file::settings().unwrap(), &settings).unwrap();
}

type View = Entity<JkkWindow>;

fn banner(view: &View, cx: &VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.svn_banner().map(|b| b.title))
}

fn said(view: &View, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| {
        let said = v.svn_state.said.iter();
        said.map(|s| s.title.clone()).collect()
    })
}

fn notice(view: &View, cx: &VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.notice.as_ref().map(|n| n.text.clone()))
}

fn click(id: impl Into<gpui_kit::ElementId>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.click(id, cx));
    cx.run_until_parked();
}

fn check(view: &View, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| v.check_svn(false, cx));
    cx.run_until_parked();
}

/// 图上那个 revision，当前分支有没有。
fn standing(view: &View, rev: u64, cx: &VisualTestContext) -> Standing {
    view.read_with(cx, |v, _| {
        let crate::Load::Loaded(model) = &v.load else {
            panic!("没有图");
        };
        let row = model.row_of(&format!("svn:{rev}")).unwrap();
        crate::paint::standing(model, row, v.svn_state.seen().as_ref())
    })
}

fn disk(svn: &SvnRepo, file: &str) -> String {
    std::fs::read_to_string(svn.wc.0.join(file)).unwrap()
}

fn subjects(svn: &SvnRepo) -> String {
    svn.wc.read_git(&["log", "--format=%s", "svn/base..HEAD"])
}

fn on_base(svn: &SvnRepo) -> bool {
    svn.wc.read_git(&["merge-base", "HEAD", "svn/base"])
        == svn.wc.read_git(&["rev-parse", "svn/base"])
}

/// 在 TortoiseSVN 里更新过：自己跟上，提交还在，磁盘没动。
#[gpui_kit::test]
fn updating_outside_is_followed_without_a_click(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-auto");
    svn.work("a2\n", "mine");
    let _config = Config::opened("flow-auto", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    svn.mate_commits("theirs");
    svn.update();
    check(&view, cx);
    assert_eq!(banner(&view, cx), None);
    assert!(said(&view, cx)[0].contains("已自动跟进"));
    // 没什么要看的，不弹框打断人
    assert!(!dialog_open(cx));
    assert!(on_base(&svn));
    assert_eq!(subjects(&svn), "mine");
    assert_eq!(disk(&svn, "Code/A.cs"), "a2\n");
    assert_eq!(svn.wc.read_git(&["status", "--porcelain"]), "");
    // 正停在当前提交上，跟到它的新版本
    let head = svn.wc.read_git(&["rev-parse", "HEAD"]);
    let selected = view.read_with(cx, |v, _| v.selected.clone());
    assert_eq!(selected, Some(head));
}

/// 设置里关着：只说，不动。打开就跟。
#[gpui_kit::test]
fn with_auto_follow_off_it_waits_until_turned_on(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-off");
    let _config = Config::opened("flow-off", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    svn.mate_commits("theirs");
    svn.update();
    check(&view, cx);
    assert!(banner(&view, cx).unwrap().contains("新内容"));
    assert!(!svn.wc.read_git(&["ls-files"]).contains("B.cs"));
    // 打开设置、保存：不用再点，也不用切窗口
    auto_follow(true);
    cx.update(|_, cx| cx.set_global(crate::settings::Saved));
    cx.run_until_parked();
    assert_eq!(banner(&view, cx), None);
    assert!(said(&view, cx)[0].contains("已自动跟进"));
    assert!(svn.wc.read_git(&["ls-files"]).contains("B.cs"));
}

/// 同一处改动撞上了：自动的不做，说清是哪个文件；点跟进给两条路，用磁盘上合并好的结果。
#[gpui_kit::test]
fn a_conflict_is_explained_and_can_use_what_is_on_disk(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-conflict");
    svn.work("mine\n", "mine");
    let _config = Config::opened("flow-conflict", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    svn.mate_writes("Code/A.cs", "theirs\n");
    svn.svn(&["update", "-q", "--accept", "postpone"]);
    svn.wc.write("Code/A.cs", b"theirs\nmine\n");
    svn.svn(&["resolve", "-q", "--accept", "working", "Code/A.cs"]);
    let before = svn.wc.read_git(&["rev-parse", "HEAD"]);
    check(&view, cx);
    let detail = view.read_with(cx, |v, _| v.svn_banner().unwrap().detail);
    assert!(detail.contains("没有自动跟进") && detail.contains("Code/A.cs"));
    assert!(!dialog_open(cx));
    // 同一个现场不反复试
    check(&view, cx);
    assert_eq!(svn.wc.read_git(&["rev-parse", "HEAD"]), before);

    click("svn-follow", cx);
    assert!(dialog_open(cx));
    assert_eq!(svn.wc.read_git(&["rev-parse", "HEAD"]), before);
    click("svn-disk", cx);
    assert!(on_base(&svn));
    assert_eq!(subjects(&svn), "mine");
    assert_eq!(svn.wc.read_git(&["show", "HEAD:Code/A.cs"]), "theirs\nmine");
    assert_eq!(disk(&svn, "Code/A.cs"), "theirs\nmine\n");
}

/// 工具栏上更新：拿到同事的，自己的提交和没提交的改动都还在。
#[gpui_kit::test]
fn updating_keeps_commits_and_uncommitted_work(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-update");
    svn.work("a2\n", "mine");
    svn.mate_commits("theirs");
    svn.wc.write("Code/A.cs", b"a2\nnot yet\n");
    svn.wc.git(&["add", "Code/A.cs"]);
    let _config = Config::opened("flow-update", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-update", cx);
    assert_eq!(notice(&view, cx), None);
    assert!(said(&view, cx)[0].contains("更新完成，现在是 r2"));
    assert_eq!(disk(&svn, "Code/B.cs"), "theirs");
    assert_eq!(disk(&svn, "Code/A.cs"), "a2\nnot yet\n");
    assert_eq!(subjects(&svn), "mine");
    assert_eq!(banner(&view, cx), None);
    // 暂存没保留，要能查到是哪些
    click(("svn-said", 0usize), cx);
    assert!(dialog_open(cx));
}

/// 更新停在冲突上：从 SVN 的横幅收尾，不给 git 的那条。放弃之后回到原样。
#[gpui_kit::test]
fn an_update_stopped_by_a_conflict_can_be_abandoned_or_finished(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-stopped");
    svn.work("mine\n", "mine");
    svn.mate_writes("Code/A.cs", "theirs\n");
    let before = svn.wc.read_git(&["rev-parse", "HEAD"]);
    let _config = Config::opened("flow-stopped", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    assert_eq!(standing(&view, 1, cx), Standing::Here);
    assert_eq!(standing(&view, 2, cx), Standing::ToUpdate);
    let git_bar =
        |cx: &mut VisualTestContext| view.update(cx, |v, cx| v.operation_bar(cx).is_some());

    click("svn-update", cx);
    assert!(dialog_open(cx));
    click("sheet-close", cx);
    // 没走完，不能记成做完了；详情还打得开
    let failed = view.read_with(cx, |v, _| v.activity.last_failed());
    assert!(failed);
    click("svn-stopped", cx);
    assert!(dialog_open(cx));
    click("sheet-close", cx);
    assert!(banner(&view, cx).unwrap().contains("上次更新"));
    assert!(!git_bar(cx));

    // 还没解决就点继续：什么都不改，还停着
    click("svn-continue", cx);
    if dialog_open(cx) {
        click("sheet-close", cx);
    }
    assert!(svn_journal::read(svn.wc.path()).unwrap().is_some());

    click("svn-abort", cx);
    assert!(dialog_open(cx));
    click("confirm-ok", cx);
    assert!(svn_journal::read(svn.wc.path()).unwrap().is_none());
    assert_eq!(svn.wc.read_git(&["rev-parse", "HEAD"]), before);
    // 分支退回去了，基线没退
    assert_eq!(standing(&view, 2, cx), Standing::ToFollow);

    // 再来一次，这回解决掉
    let op = Op::Svn(SvnOp::FollowManual);
    view.update(cx, |v, cx| v.start(op, cx));
    cx.run_until_parked();
    click("sheet-close", cx);
    svn.wc.write("Code/A.cs", b"both\n");
    svn.wc.git(&["add", "Code/A.cs"]);
    click("svn-continue", cx);
    assert_eq!(banner(&view, cx), None);
    assert!(on_base(&svn));
    assert_eq!(standing(&view, 2, cx), Standing::Here);
    let disk = view.read_with(cx, |v, _| v.svn_state.seen().and_then(|s| s.disk));
    assert_eq!(disk.map(|d| (d.low, d.high)), Some((2, 2)));
    assert_eq!(svn.wc.read_git(&["show", "HEAD:Code/A.cs"]), "both");
}

/// 按钮点下去时停着的已经是另一次：不能替用户收尾别的。
#[gpui_kit::test]
fn a_button_for_another_run_does_nothing(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-other-run");
    svn.work("mine\n", "mine");
    svn.mate_writes("Code/A.cs", "theirs\n");
    let _config = Config::opened("flow-other-run", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    click("svn-update", cx);
    let op = Op::Svn(SvnOp::Abort {
        opid: "another".into(),
        flow: svn_journal::Flow::SyncIn,
    });
    view.update(cx, |v, cx| v.start(op, cx));
    cx.run_until_parked();
    assert!(notice(&view, cx).unwrap().contains("什么都没做"));
    // 也没把这次的话记到停着的那一次头上
    let journal = svn_journal::read(svn.wc.path()).unwrap().unwrap();
    assert!(journal
        .last_error
        .is_none_or(|e| !e.message.contains("什么都没做")));
}

/// 切到停在旧基线上的分支：先问，两条路都走得通。
#[gpui_kit::test]
fn switching_to_a_branch_left_behind_asks_first(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-behind");
    let _config = Config::opened("flow-behind", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    // 带着和 SVN 撞上的提交，跟进时不会一起移动
    svn.wc.git(&["checkout", "-q", "-b", "old"]);
    svn.work("old\n", "old work");
    svn.wc.git(&["checkout", "-q", "work"]);
    svn.mate_writes("Code/A.cs", "theirs\n");
    svn.update();
    check(&view, cx);
    let branch = || svn.wc.read_git(&["branch", "--show-current"]);
    let ask = |cx: &mut VisualTestContext| {
        let op = Op::Checkout(Target::Branch("old".into()));
        view.update(cx, |v, cx| v.start(op, cx));
        cx.run_until_parked();
        assert!(dialog_open(cx));
        assert_eq!(notice(&view, cx), None);
        assert_eq!(branch(), "work");
    };
    ask(cx);
    click("sheet-close", cx);
    assert_eq!(branch(), "work");
    // 弹框打开时焦点在第一个按钮上：不看就按空格，不会切过去
    ask(cx);
    let keystroke = Keystroke::parse("space").unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();
    assert_eq!(branch(), "work");
    assert!(cx.read_from_clipboard().is_some(), "先到的该是「复制」");
    click("sheet-close", cx);
    ask(cx);
    click("svn-only-switch", cx);
    assert_eq!(branch(), "old");
    assert!(banner(&view, cx).unwrap().contains("落后"));
    svn.wc.git(&["checkout", "-q", "work"]);
    ask(cx);
    click("svn-switch-follow", cx);
    // 停在冲突上，由横幅接着走
    assert!(banner(&view, cx).unwrap().contains("手动跟进"));
}

/// git 不管的文件在更新时撞上：列出来，在这里选一边，之后能再更新。
#[gpui_kit::test]
fn an_svn_conflict_outside_git_is_resolved_here(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-svn-conflict");
    svn.mate_writes("Art/note.txt", "one\n");
    svn.update();
    svn.wc.write("Art/note.txt", b"mine\n");
    svn.mate_writes("Art/note.txt", "theirs\n");
    let _config = Config::opened("flow-svn-conflict", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let left = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.svn_state.conflicts.len());
    click("svn-update", cx);
    assert_eq!(left(cx), 1);
    assert!(dialog_open(cx));
    // 第一个按钮是「用我的」：会丢掉服务器那边的，先问
    click("sheet-2-0", cx);
    assert!(dialog_open(cx) && left(cx) == 1);
    click("confirm-ok", cx);
    assert_eq!(left(cx), 0);
    assert_eq!(disk(&svn, "Art/note.txt"), "mine\n");
}

/// 认不出是谁时，跟进报告里能填上自己的 SVN 用户名。
#[gpui_kit::test]
fn the_follow_report_takes_my_svn_user_name(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("flow-user");
    svn.work("mine\n", "mine");
    let _config = Config::opened("flow-user", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    svn.mate_commits("theirs");
    svn.update();
    check(&view, cx);
    let open = |cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| {
            let said = v.svn_state.said.last().cloned().unwrap();
            v.show_said(&said, window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
    };
    let user = || {
        let config = jkk_core::engine::svn_config::read_config(svn.wc.path());
        config.unwrap().svn_user
    };
    open(cx);
    // 焦点不在输入框里，随手一个回车只关框
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!dialog_open(cx));
    assert_eq!(user(), None);

    // 在输入框里，回车是保存
    open(cx);
    click("svn-user-name", cx);
    cx.simulate_input("alice");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(user().as_deref(), Some("alice"));
    assert!(dialog_open(cx));

    // 走到「保存」上按回车也是
    cx.simulate_input("2");
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    assert_eq!(user().as_deref(), Some("alice2"));
    assert!(dialog_open(cx));
}

/// 被钉住的目录一直有提醒；真被拽回去了由侧栏的横幅说，两处不重复。
#[gpui_kit::test]
fn a_pinned_external_stays_mentioned(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("flow-pinned");
    svn.svn(&["propset", "-q", "svn:externals", "^/Code@1 lib", "Code"]);
    svn.svn(&["commit", "-q", "-m", "pin"]);
    svn.update();
    svn.init();
    let _config = Config::opened("flow-pinned", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let notes = view.read_with(cx, |v, _| v.top_notes());
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].title.contains("Code/lib") && notes[0].detail.contains("r1"));

    // 说的是真的：引擎不肯更新这种仓库
    let refused = jkk_core::engine::svn_sync_check::preview_sync_in(svn.wc.path()).unwrap_err();
    assert_eq!(refused.code, "sync_in_pinned_unsupported");

    view.update(cx, |v, _| {
        let status = v.svn_state.facts.status.as_mut().unwrap();
        status.verdict = jkk_core::engine::svn_sync::SyncVerdict::PinnedReset {
            external: "Code/lib".into(),
            node_rev: 1,
            baseline_rev: 2,
        };
    });
    assert!(view.read_with(cx, |v, _| v.top_notes()).is_empty());
}
