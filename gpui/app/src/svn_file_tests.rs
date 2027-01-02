//! 文件历史、Blame、搜索里的 SVN。

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ClipboardItem, Entity, TestAppContext, VisualTestContext};
use jkk_view::history::{target_for_workdir, Tab};

use super::{current, window, Config};
use crate::blame::BlameEvent;
use crate::file_history::FileHistory;
use crate::test_repo::SvnRepo;
use crate::JkkWindow;

/// 初始化之前 `Code/A.cs` 已经有三个 SVN 提交：r1 一行，同事的 r2、r3 各加一行。
fn old_file(name: &str) -> SvnRepo {
    let svn = SvnRepo::raw(name);
    svn.mate_writes("Code/A.cs", "a1\nsecond\n");
    svn.mate_writes("Code/A.cs", "a1\nsecond\nthird\n");
    svn.update();
    svn.init();
    svn
}

fn open(
    tab: Tab,
    cx: &mut TestAppContext,
) -> (
    Entity<JkkWindow>,
    Entity<FileHistory>,
    &mut VisualTestContext,
) {
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| {
        v.open_history(target_for_workdir("Code/A.cs", true).on(tab), cx)
    });
    cx.run_until_parked();
    let history = view.read_with(cx, |v, _| v.history.clone()).unwrap();
    (view, history, cx)
}

fn listed(history: &Entity<FileHistory>, cx: &VisualTestContext) -> Vec<String> {
    history.read_with(cx, |h, _| h.listed())
}

fn who(history: &Entity<FileHistory>, cx: &VisualTestContext) -> Vec<String> {
    history.read_with(cx, |h, cx| h.blame_pane().read(cx).who())
}

/// 点列表里的第几行。
fn click_row(ix: usize, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("history-row", ix), cx);
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_baseline_lists_the_revisions_it_brought_in(cx: &mut TestAppContext) {
    let svn = old_file("file-log");
    let mine = svn.work("a1\nsecond\nthird\nmine\n", "mine");
    let _config = Config::opened("file-log", &[&svn.wc]);
    let (view, history, cx) = open(Tab::History, cx);
    let list = listed(&history, cx);
    assert_eq!(list[0], "mine|");
    assert!(list[1].ends_with("|3 次 SVN 提交"), "{list:?}");
    // 说明有好几行时只写第一行
    assert_eq!(list[2..], ["r3 a1", "r2 a1", "r1 r1"]);
    // 明细晚到也不换掉正在看的
    let selected = history.read_with(cx, |h, _| h.selected().map(|e| e.id.clone()));
    assert_eq!(selected, Some(mine));

    click_row(3, cx);
    let (rev, text) = history.read_with(cx, |h, cx| (h.picked_revision(), h.pane_text(cx)));
    assert_eq!(rev, Some(2));
    assert!(
        text.contains("+second") && !text.contains("+third"),
        "{text}"
    );

    // 又提交了一次：SVN 明细留着，看着的那条也不动
    svn.work("a1\nsecond\nthird\nagain\n", "again");
    history.update(cx, |h, cx| h.changed(true, cx));
    cx.run_until_parked();
    assert_eq!(listed(&history, cx).len(), 6);
    assert_eq!(history.read_with(cx, |h, _| h.picked_revision()), Some(2));

    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("entry-reveal", cx);
    });
    cx.run_until_parked();
    let selected = view.read_with(cx, |v, _| v.selected.clone());
    assert_eq!(selected.as_deref(), Some("svn:2"));
}

#[gpui_kit::test]
fn an_unreachable_server_leaves_the_git_history_and_can_be_retried(cx: &mut TestAppContext) {
    let svn = old_file("file-log-offline");
    let _config = Config::opened("file-log-offline", &[&svn.wc]);
    let (repo, away) = (svn.root.join("repo"), svn.root.join("away"));
    std::fs::rename(&repo, &away).unwrap();
    let (_, history, cx) = open(Tab::History, cx);
    let list = listed(&history, cx);
    assert!(list[0].ends_with("|没取到 SVN 明细"), "{list:?}");
    assert_eq!(list[1..], ["more"]);
    assert!(history.read_with(cx, |h, _| h.svn_failure().is_some()));
    assert!(history.read_with(cx, |h, _| h.selected().is_some()));

    std::fs::rename(&away, &repo).unwrap();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("svn-more", cx);
    });
    cx.run_until_parked();
    assert_eq!(listed(&history, cx)[1..], ["r3 a1", "r2 a1", "r1 r1"]);
    assert!(history.read_with(cx, |h, _| h.svn_failure().is_none()));
}

#[gpui_kit::test]
fn blame_names_the_real_revision_of_baseline_lines(cx: &mut TestAppContext) {
    let svn = old_file("file-blame");
    let mine = svn.work("a1\nsecond\nthird\nmine\n", "mine");
    let _config = Config::opened("file-blame", &[&svn.wc]);
    let (_, history, cx) = open(Tab::Blame, cx);
    let pending = "0".repeat(40);
    assert_eq!(who(&history, cx), ["r1", "r2", "r3", &mine]);
    let pane = history.read_with(cx, |h, _| h.blame_pane());
    assert!(pane.read_with(cx, |p, _| p.notes().is_empty()));

    // 边改边看：上面插一行，出处跟着行走；服务器这时断了也不受影响
    svn.unplug();
    svn.wc.write("Code/A.cs", b"new\na1\nsecond\nthird\nmine\n");
    history.update(cx, |h, cx| h.changed(false, cx));
    cx.run_until_parked();
    assert_eq!(who(&history, cx), [&pending, "r1", "r2", "r3", &mine]);

    let baseline = pane.read_with(cx, |p, _| p.commits()[1].clone());
    pane.update(cx, |_, cx| {
        cx.emit(BlameEvent::Revision { rev: 2, baseline })
    });
    cx.run_until_parked();
    history.read_with(cx, |h, _| {
        assert_eq!(h.picked_revision(), Some(2));
        assert!(h.tab == Tab::History);
    });
}

/// `svn blame` 可能要几十秒，这期间每存一次都不能再起一个。
#[gpui_kit::test]
fn saving_while_svn_blame_runs_does_not_start_another(cx: &mut TestAppContext) {
    let svn = old_file("file-blame-busy");
    let _config = Config::opened("file-blame-busy", &[&svn.wc]);
    let (_, history, cx) = open(Tab::History, cx);
    let pane = history.read_with(cx, |h, _| h.blame_pane());
    pane.update(cx, |p, cx| p.show(cx));
    // 走到正在查、还没查完的那一刻
    while pane.read_with(cx, |p, _| p.notes().is_empty()) {
        assert!(cx.executor().tick());
    }
    let pending = "0".repeat(40);
    svn.wc.write("Code/A.cs", b"new\na1\nsecond\nthird\n");
    history.update(cx, |h, cx| h.changed(false, cx));
    cx.run_until_parked();
    assert_eq!(who(&history, cx), [&pending, "r1", "r2", "r3"]);
    assert_eq!(pane.read_with(cx, |p, _| p.lookups), 1);
}

#[gpui_kit::test]
fn blame_without_the_server_keeps_the_baseline_and_says_why(cx: &mut TestAppContext) {
    let svn = old_file("file-blame-offline");
    let base = svn.wc.read_git(&["rev-parse", "svn/base"]);
    let _config = Config::opened("file-blame-offline", &[&svn.wc]);
    svn.unplug();
    let (_, history, cx) = open(Tab::Blame, cx);
    assert_eq!(who(&history, cx), vec![base.clone(), base.clone(), base]);
    let pane = history.read_with(cx, |h, _| h.blame_pane());
    let notes = pane.read_with(cx, |p, _| p.notes());
    assert!(notes[0].starts_with("没查到 SVN 出处："), "{notes:?}");
}

fn search(text: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-f");
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_revision_is_found_by_a_file_git_does_not_manage(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-search");
    svn.mate_writes("Code/Art/图 1.prefab", "one");
    svn.mate_writes("Code/A.cs", "two");
    let _config = Config::opened("rev-search", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    search("图", cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.svn_search_note(), None);
    });
    // 文件名是后来才读到的，不抢走选中；按 Enter 才过去
    cx.simulate_keystrokes("enter");
    let selected = view.read_with(cx, |v, _| v.selected.clone());
    assert_eq!(selected.as_deref(), Some("svn:2"));
}

#[gpui_kit::test]
fn searching_without_the_server_says_what_is_missing(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-search-offline");
    svn.mate_writes("Code/Art/图 1.prefab", "one");
    let _config = Config::opened("rev-search-offline", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let (repo, away) = (svn.root.join("repo"), svn.root.join("away"));
    std::fs::rename(&repo, &away).unwrap();
    search("图", cx);
    let note = view.read_with(cx, |v, _| v.svn_search_note()).unwrap().0;
    assert!(note.starts_with("SVN 提交改的文件没读全"), "{note}");

    // 重新开始搜就再试一次
    std::fs::rename(&away, &repo).unwrap();
    cx.simulate_keystrokes("escape");
    search("图", cx);
    assert!(view.read_with(cx, |v, _| v.svn_search_note().is_none()));
    cx.simulate_keystrokes("enter");
    let selected = view.read_with(cx, |v, _| v.selected.clone());
    assert_eq!(selected.as_deref(), Some("svn:2"));
}

#[gpui_kit::test]
fn a_silent_server_does_not_stop_the_search_in_local_commits(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-search-hang");
    let mine = svn.work("a2\n", "mine");
    svn.mate_writes("Code/Art/图 1.prefab", "one");
    let _config = Config::opened("rev-search-hang", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| v.hang_server(cx));
    search("a.cs", cx);
    assert!(!view.read_with(cx, |v, _| v.search.misses(v.row_of(&mine))));
}
