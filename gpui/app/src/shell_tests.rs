//! 窗口里的操作：开一个测试窗口，真的按键，看标签页、命令窗口、设置框、搜提交怎么变。
#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use std::path::PathBuf;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Entity, Focusable as _, TestAppContext, VisualTestContext,
};
use jkk_core::engine::app_settings::{self, AppSettings};
#[cfg(unix)]
use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::session::{self, Session};
use jkk_core::engine::{svn_follow_mark, svn_lock};
use jkk_view::changes::commit::Draft;
use jkk_view::history::{BlameRev, Tab};

use super::Shell;
use crate::blame::BlameEvent;
use crate::checkout::Target;
use crate::file_history::HistoryEvent;
#[cfg(unix)]
use crate::file_menu::FileAsk;
use crate::ops::Op;
use crate::pages::Page;
use crate::sidebar::Ask;
use crate::test_repo::{Repo, SvnRepo};
use crate::{prefs_file, JkkWindow};

#[path = "block_tests.rs"]
mod block;
#[path = "desktop/shell_tests.rs"]
mod desktop_tests;
#[path = "small_tests.rs"]
mod small;
#[path = "svn_file_tests.rs"]
mod svn_file_tests;
#[path = "svn_flow_tests.rs"]
mod svn_flow;
#[path = "svn_rev_tests.rs"]
mod svn_rev_tests;

/// 这个测试自己的配置目录。
struct Config(PathBuf);

impl Config {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("jkk-shell-{}-{name}", std::process::id()));
        prefs_file::TEST_DIR.set(Some(dir.clone()));
        Config(dir)
    }

    /// 上次开着这些仓库，停在第一个。
    fn opened(name: &str, repos: &[&Repo]) -> Self {
        let config = Config::new(name);
        let tabs: Vec<_> = repos.iter().map(|r| r.path().to_string()).collect();
        let active = tabs.first().cloned();
        let path = prefs_file::session().unwrap();
        session::save_to(&path, &Session::new(tabs, active, Vec::new())).unwrap();
        config
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        prefs_file::TEST_DIR.set(None);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo
}

fn window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    // 监听文件的线程会从外面叫醒，不是每次都按同一个次序
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let mut shell = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Shell::new(None, window, cx));
        shell = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (shell.unwrap(), cx)
}

fn names(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        s.tabs.list().iter().map(|t| t.path.clone()).collect()
    })
}

fn current(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<JkkWindow> {
    shell.read_with(cx, |s, _| s.view().cloned()).unwrap()
}

fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
}

#[gpui_kit::test]
fn tabs_are_restored_and_read_only_when_looked_at(cx: &mut TestAppContext) {
    let (a, b) = (repo("tabs-a"), repo("tabs-b"));
    let _config = Config::opened("tabs", &[&a, &b]);
    let (shell, cx) = window(cx);
    assert_eq!(names(&shell, cx), [a.path(), b.path()]);
    let loaded = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let list = s.tabs.list().iter();
            list.map(|t| t.view.is_some()).collect::<Vec<_>>()
        })
    };
    assert_eq!(loaded(cx), [true, false]);

    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    assert_eq!(loaded(cx), [true, true]);
    // 下次打开停在这个上
    let saved = session::load_from(&prefs_file::session().unwrap());
    assert_eq!(saved.active_tab.as_deref(), Some(b.path()));
}

#[gpui_kit::test]
fn a_tab_with_a_running_operation_stays_until_it_is_done(cx: &mut TestAppContext) {
    let a = repo("busy");
    a.git(&["branch", "other"]);
    let _config = Config::opened("busy", &[&a]);
    let (shell, cx) = window(cx);

    let view = current(&shell, cx);
    shell.update_in(cx, |shell, window, cx| {
        let op = Op::Checkout(Target::Branch("other".into()));
        view.update(cx, |view, cx| view.start(op, cx));
        shell.close(0, window, cx);
        assert_eq!(shell.tabs.list().len(), 1);
        assert!(shell.note.as_ref().unwrap().contains("等它做完再关"));
        shell.close_many(None, window, cx);
        assert_eq!(shell.tabs.list().len(), 1);
    });

    cx.run_until_parked();
    assert_eq!(a.read_git(&["branch", "--show-current"]), "other");
    shell.update_in(cx, |shell, window, cx| shell.close(0, window, cx));
    assert!(names(&shell, cx).is_empty());
}

#[gpui_kit::test]
fn deleting_a_worktree_closes_its_tab(cx: &mut TestAppContext) {
    let a = repo("wt-main");
    let tree = Repo(a.0.with_file_name(format!("jkk-gpui-{}-wt", std::process::id())));
    a.git(&["worktree", "add", "-q", "-b", "side", tree.path()]);
    let _config = Config::opened("wt", &[&a, &tree]);
    let (shell, cx) = window(cx);
    assert_eq!(names(&shell, cx).len(), 2);

    let view = current(&shell, cx);
    let worktree = view.read_with(cx, |v, cx| {
        let trees = v.sidebar.read(cx).worktrees().iter();
        let mut side = trees.filter(|t| t.branch == "side");
        side.next().unwrap().path.clone()
    });
    view.update_in(cx, |view, window, cx| {
        let name = "side".to_string();
        view.ask(&Ask::DeleteWorktree { name, worktree }, window, cx);
    });
    cx.run_until_parked();
    assert!(dialog_open(cx));
    cx.update(|window, cx| window.click("delete-ok", cx));
    cx.run_until_parked();
    assert!(!tree.0.exists());
    assert_eq!(names(&shell, cx), [a.path()]);
}

#[gpui_kit::test]
fn keys_stay_inside_the_palette(cx: &mut TestAppContext) {
    let a = repo("palette");
    a.git(&["branch", "one"]);
    a.git(&["branch", "two"]);
    let _config = Config::opened("palette", &[&a]);
    let (shell, cx) = window(cx);

    cx.simulate_keystrokes("ctrl-p");
    let palette = shell.read_with(cx, |s, _| s.palette.clone()).unwrap();
    let typing = |cx: &mut VisualTestContext| {
        palette.update_in(cx, |p, window, cx| {
            p.input.focus_handle(cx).is_focused(window)
        })
    };
    assert!(typing(cx));
    // 焦点跑到后面那层，接着按的键就会点到按钮和菜单
    cx.simulate_keystrokes("tab");
    assert!(typing(cx));
    cx.simulate_keystrokes("shift-tab");
    assert!(typing(cx));

    // 到头了不绕回去，也不越界
    cx.simulate_keystrokes("up");
    assert_eq!(palette.read_with(cx, |p, _| p.at), 0);
    cx.simulate_input("two");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.palette.is_none()));
    assert_eq!(a.read_git(&["branch", "--show-current"]), "two");

    cx.simulate_keystrokes("ctrl-p escape");
    assert!(shell.read_with(cx, |s, _| s.palette.is_none()));
}

#[gpui_kit::test]
fn settings_refuse_a_bad_interval_and_close_once_saved(cx: &mut TestAppContext) {
    let _config = Config::new("settings");
    let path = prefs_file::settings().unwrap();
    // 正式版设的，这里不管
    let old = AppSettings {
        close_to_tray: false,
        ..Default::default()
    };
    app_settings::save_to(&path, &old).unwrap();
    let (shell, cx) = window(cx);

    let minutes = |cx: &mut VisualTestContext, text: &str| {
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    };
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    assert!(dialog_open(cx));
    // 框开着时别的快捷键不管用
    cx.simulate_keystrokes("ctrl-p");
    assert!(shell.read_with(cx, |s, _| s.palette.is_none()));

    cx.simulate_keystrokes("tab");
    minutes(cx, "3");
    assert!(dialog_open(cx));
    assert_eq!(app_settings::load_from(&path), old);

    minutes(cx, "15");
    assert!(!dialog_open(cx));
    let new = AppSettings {
        auto_fetch_minutes: 15,
        ..old
    };
    assert_eq!(app_settings::load_from(&path), new);
}

#[gpui_kit::test]
fn searching_steps_through_hits_and_escape_clears(cx: &mut TestAppContext) {
    let a = repo("search");
    for name in ["map-1.txt", "other.txt", "map-2.txt"] {
        a.write(name, b"1\n");
        a.commit();
    }
    let _config = Config::opened("search", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let picked = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.selected.clone());
    let nth = |n: &str| a.read_git(&["rev-parse", &format!("HEAD~{n}")]);

    cx.simulate_keystrokes("ctrl-f");
    // 只在文件名里有的字：每个提交的说明都一样。一次贴进去：逐字打的话，单个 a 会先命中某个提交号
    cx.write_to_clipboard(ClipboardItem::new_string("map-".into()));
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    // 打开就选着当前提交，它正好命中
    assert_eq!(picked(cx), Some(nth("0")));
    cx.simulate_keystrokes("enter");
    assert_eq!(picked(cx), Some(nth("2")));
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(picked(cx), Some(nth("0")));
    cx.simulate_keystrokes("f3");
    assert_eq!(picked(cx), Some(nth("2")));

    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(cx, |v, _| v.search.active()));
    // 清空只是不搜了，选中的留着
    assert_eq!(picked(cx), Some(nth("2")));
}

/// 一个改过名的文件：先加、再改、再改名并改一行；另一条分支上还有别的提交。
fn renamed(name: &str) -> Repo {
    let a = Repo::new(name);
    a.write("old.txt", b"one\ntwo\nthree\n");
    a.write("other.txt", b"x\n");
    a.commit();
    a.write("old.txt", b"one\nTWO\nthree\n");
    a.commit();
    a.git(&["mv", "old.txt", "new.txt"]);
    a.write("new.txt", b"one\nTWO\nthree\nfour\n");
    a.commit();
    a
}

#[gpui_kit::test]
fn a_file_picked_in_the_palette_opens_its_history(cx: &mut TestAppContext) {
    let a = renamed("history");
    let _config = Config::opened("history", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let nth = |n: &str| a.read_git(&["rev-parse", &format!("HEAD~{n}")]);

    cx.simulate_keystrokes("ctrl-p");
    cx.simulate_input("文件历史");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let palette = shell.read_with(cx, |s, _| s.palette.clone()).unwrap();
    let typed = |cx: &VisualTestContext| palette.read_with(cx, |p, cx| p.input.read(cx).value());
    assert_eq!(typed(cx), "");
    // Esc 先退回上一步，原来输入的还在
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(typed(cx), "文件历史");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("new");
    // 不等筛完就按：执行的得是筛出来的，不是上一次的第一条
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.palette.is_none()));

    let history = view.read_with(cx, |v, _| v.history.clone()).unwrap();
    let selected = |cx: &VisualTestContext| {
        history.read_with(cx, |h, _| {
            let e = h.selected().unwrap();
            (e.id.clone(), e.path.clone())
        })
    };
    assert_eq!(selected(cx), (nth("0"), "new.txt".to_string()));

    // 仓库里又多了一个提交：列表跟着变，看着的那条不动
    let seen = nth("0");
    a.write("new.txt", b"five\n");
    a.commit();
    history.update(cx, |h, cx| h.changed(true, cx));
    cx.run_until_parked();
    assert_eq!(selected(cx).0, nth("0"));
    assert_ne!(seen, nth("0"));

    cx.update(|window, cx| window.click("history-back", cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.history.is_none() && v.page == Page::Commits));
}

#[gpui_kit::test]
fn blame_goes_back_through_a_rename(cx: &mut TestAppContext) {
    let a = renamed("blame");
    let _config = Config::opened("blame", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let nth = |n: &str| a.read_git(&["rev-parse", &format!("HEAD~{n}")]);

    a.write("new.txt", b"one\nTWO\nthree\nfour\nfive\n");
    view.update(cx, |v, cx| v.open_file(Tab::Blame, "new.txt", cx));
    cx.run_until_parked();
    let history = view.read_with(cx, |v, _| v.history.clone()).unwrap();
    let pane = history.read_with(cx, |h, _| h.blame_pane());
    let commits = |cx: &VisualTestContext| pane.read_with(cx, |p, _| p.commits());
    let pending = "0".repeat(40);
    assert_eq!(
        commits(cx),
        [nth("2"), nth("1"), nth("2"), nth("0"), pending]
    );

    // 工作区变了，看着工作区那一版的要跟着变
    a.write("new.txt", b"one\nTWO\nthree\nfour\n");
    history.update(cx, |h, cx| h.changed(false, cx));
    cx.run_until_parked();
    assert_eq!(commits(cx).len(), 4);

    let old = BlameRev {
        rev: Some(nth("1")),
        path: "old.txt".into(),
    };
    pane.update(cx, |p, cx| p.look_at(old, cx));
    cx.run_until_parked();
    assert_eq!(commits(cx), [nth("2"), nth("1"), nth("2")]);
    cx.update(|window, cx| window.click("blame-back", cx));
    cx.run_until_parked();
    assert_eq!(commits(cx).len(), 4);
    pane.read_with(cx, |p, _| assert_eq!(p.rev().rev, None));

    // 点一段：历史里有这个提交，就看它的改动
    pane.update(cx, |_, cx| cx.emit(BlameEvent::Commit(nth("1"))));
    cx.run_until_parked();
    history.read_with(cx, |h, _| {
        assert_eq!(h.selected().unwrap().id, nth("1"));
        assert!(h.tab == Tab::History);
    });
    // 在图上定位：回到提交图，选中它
    history.update(cx, |_, cx| cx.emit(HistoryEvent::Reveal(nth("1"))));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.selected, Some(nth("1")));
        assert!(v.history.is_none() && v.page == Page::Commits);
    });
}

#[gpui_kit::test]
fn a_new_file_has_no_history_and_says_so(cx: &mut TestAppContext) {
    let a = repo("history-new");
    a.write("new.txt", b"1\n");
    let _config = Config::opened("history-new", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| v.open_file(Tab::History, "new.txt", cx));
    view.read_with(cx, |v, _| {
        assert!(v.history.is_none());
        assert!(v.notice.as_ref().unwrap().text.contains("新文件还没有历史"));
    });
}

#[gpui_kit::test]
fn the_file_tree_shows_the_repository_as_it_was(cx: &mut TestAppContext) {
    let a = renamed("tree");
    let _config = Config::opened("tree", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let nth = |n: &str| a.read_git(&["rev-parse", &format!("HEAD~{n}")]);

    view.update(cx, |v, cx| v.pick(&nth("0"), cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("tab-files", cx));
    cx.run_until_parked();
    let browser = view.read_with(cx, |v, cx| v.detail.read(cx).browser());
    let seen = |cx: &VisualTestContext| browser.read_with(cx, |b, _| b.seen());
    // 从改动里接着看同一个文件的全文，不只是改到的几行
    assert_eq!(seen(cx), ("new.txt".to_string(), "19 B，4 行".to_string()));

    // 换到更早的提交：那时还没有这个名字
    view.update(cx, |v, cx| v.pick(&nth("2"), cx));
    cx.run_until_parked();
    assert_eq!(seen(cx).1, "刚才看的文件不在这个提交里");
}

#[gpui_kit::test]
fn right_clicking_a_changed_file_leads_to_its_history(cx: &mut TestAppContext) {
    let a = renamed("menu");
    let _config = Config::opened("menu", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let nth = |n: &str| a.read_git(&["rev-parse", &format!("HEAD~{n}")]);
    view.update(cx, |v, cx| v.pick(&nth("2"), cx));
    cx.run_until_parked();

    // 第一个提交加了两个文件，第二行是 other.txt
    cx.update(|window, cx| window.within("file-tree").right_click(1usize, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let history = v.history.as_ref().unwrap().read(cx);
        assert_eq!(history.selected().unwrap().path, "other.txt");
    });
}

/// 外部对比真的启动一个程序：工具换成 `cp`，看它拿到的两份内容。
#[cfg(unix)]
#[gpui_kit::test]
fn comparing_hands_both_versions_to_the_tool(cx: &mut TestAppContext) {
    let a = renamed("compare");
    let config = Config::opened("compare", &[&a]);
    let out = config.0.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let tools = format!(
        r#"{{"version": 1, "defaultDiff": "cp", "defaultMerge": null, "rules": [], "tools": [
            {{"id": "cp", "label": "CP", "program": "cp", "diffArgs": ["$LOCAL", "$REMOTE", "{}"]}},
            {{"id": "bad", "label": "BAD", "program": "false", "diffArgs": []}}]}}"#,
        out.display()
    );
    std::fs::write(prefs_file::external_tools().unwrap(), tools).unwrap();
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);

    let head = a.read_git(&["rev-parse", "HEAD"]);
    let ask = |tool: &str| FileAsk::Compare {
        tool: tool.into(),
        target: DiffTarget::Commit {
            oid: head.clone(),
            file: "new.txt".into(),
            old_file: Some("old.txt".into()),
        },
    };
    view.update(cx, |v, cx| v.on_file(&ask("cp"), cx));
    let copied = || {
        let files = std::fs::read_dir(&out).unwrap();
        let mut texts: Vec<_> = files
            .map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap())
            .collect();
        texts.sort_by_key(String::len);
        texts
    };
    let wait = |cx: &mut VisualTestContext, done: &dyn Fn(&VisualTestContext) -> bool| {
        for _ in 0..200 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    wait(cx, &|_| copied().len() == 2);
    assert_eq!(copied(), ["one\nTWO\nthree\n", "one\nTWO\nthree\nfour\n"]);
    let said = |cx: &VisualTestContext| {
        view.read_with(cx, |v, _| v.notice.as_ref().map(|n| n.text.clone()))
    };
    assert_eq!(said(cx), None);

    // 工具出了毛病要说，正常结束不打扰
    // 上一次的锁要等 cp 退出后才放开，早了会说这个文件还开着
    for _ in 0..50 {
        view.update(cx, |v, cx| {
            v.notice = None;
            v.on_file(&ask("bad"), cx);
        });
        wait(cx, &|cx| said(cx).is_some());
        if said(cx).unwrap().contains("BAD") {
            break;
        }
    }
    let said = said(cx).unwrap();
    assert!(said.contains("对比 new.txt：BAD 退出码 1"), "{said}");
}

/// 切走之后确认框才算好：不能盖在另一个仓库上，点下去丢的却是这个仓库的改动。
#[gpui_kit::test]
fn a_confirmation_never_pops_up_over_another_repo(cx: &mut TestAppContext) {
    let (a, b) = (repo("ask-a"), repo("ask-b"));
    for r in [&a, &b] {
        r.write("a.txt", b"changed\n");
    }
    let _config = Config::opened("ask", &[&a, &b]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| v.go_to(Page::Changes, cx));
    cx.run_until_parked();
    let local = view.read_with(cx, |v, _| v.local.clone());
    let discard = |cx: &mut VisualTestContext| {
        local.update_in(cx, |l, window, cx| l.discard_first(window, cx));
    };

    discard(cx);
    shell.update_in(cx, |s, window, cx| s.activate(1, window, cx));
    cx.run_until_parked();
    assert!(!dialog_open(cx));
    assert_eq!(std::fs::read(a.0.join("a.txt")).unwrap(), b"changed\n");

    // 强制推送、放弃合并走的是另一条
    view.update_in(cx, |v, window, cx| {
        assert!(!v.may_ask("强制推送", window, cx));
        assert!(v.notice.as_ref().unwrap().text.contains("没有强制推送"));
    });

    // 切回来再丢弃，照常会问
    shell.update_in(cx, |s, window, cx| s.activate(0, window, cx));
    cx.run_until_parked();
    discard(cx);
    cx.run_until_parked();
    assert!(dialog_open(cx));

    // 反过来：框先弹了，选好的文件夹才回来，也不能把标签页换掉
    let c = repo("ask-c");
    shell.update_in(cx, |s, window, cx| {
        s.open_picked(c.path().to_string(), window, cx);
        assert_eq!(s.tabs.active_index(), 0);
        assert_eq!(s.tabs.list().len(), 2);
        assert!(s.note.as_ref().unwrap().contains("没有打开"));
    });
}

#[gpui_kit::test]
fn a_tab_stays_while_its_commit_is_running(cx: &mut TestAppContext) {
    let (a, b) = (repo("commit-a"), repo("commit-b"));
    a.write("a.txt", b"2\n");
    a.git(&["add", "-A"]);
    let hook = a.0.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 钩子不让过 >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _config = Config::opened("commit-run", &[&a, &b]);
    let (shell, cx) = window(cx);
    let local = current(&shell, cx).read_with(cx, |v, _| v.local.clone());
    let draft = Draft {
        subject: "写好的说明".into(),
        ..Default::default()
    };
    let sent = draft.clone();
    local.update_in(cx, |l, window, cx| {
        l.restore_draft(sent, window, cx);
        l.commit_now(window, cx);
        assert!(l.busy());
    });
    shell.update_in(cx, |s, window, cx| {
        s.close(0, window, cx);
        assert_eq!(s.tabs.list().len(), 2);
        // 切走，失败时人在别的标签页上
        s.activate(1, window, cx);
    });
    cx.run_until_parked();
    let note = shell.read_with(cx, |s, _| s.note.clone()).unwrap();
    assert!(
        note.contains("没有提交") && note.contains("钩子不让过"),
        "{note}"
    );

    // 这时能关了；说明留着，再打开还在
    shell.update_in(cx, |s, window, cx| s.close(0, window, cx));
    assert_eq!(names(&shell, cx), [b.path()]);
    shell.update_in(cx, |s, window, cx| s.open(a.path().to_string(), window, cx));
    cx.run_until_parked();
    let local = current(&shell, cx).read_with(cx, |v, _| v.local.clone());
    assert_eq!(local.read_with(cx, |l, cx| l.draft(cx)), draft);
}

#[gpui_kit::test]
fn opening_a_repo_while_restoring_keeps_the_old_tabs(cx: &mut TestAppContext) {
    let (a, b, c) = (repo("early-a"), repo("early-b"), repo("early-c"));
    let _config = Config::opened("early", &[&a, &b]);
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let mut shell = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Shell::new(None, window, cx));
        // 上次的还没读回来
        view.update(cx, |s, cx| {
            assert!(s.restoring);
            s.open(c.path().to_string(), window, cx);
        });
        shell = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    let shell = shell.unwrap();
    cx.run_until_parked();
    assert_eq!(names(&shell, cx), [c.path(), a.path(), b.path()]);
    shell.read_with(cx, |s, _| assert_eq!(s.tabs.active_index(), 0));
    let saved = session::load_from(&prefs_file::session().unwrap());
    assert_eq!(saved.tabs.len(), 3);
}

/// 连同 worktree 删分支，开着它、而且正在监听它的标签页也要关。
#[gpui_kit::test]
fn deleting_a_branch_with_its_worktree_closes_that_tab(cx: &mut TestAppContext) {
    let a = repo("del-main");
    let tree = Repo(a.0.with_file_name(format!("jkk-gpui-{}-del-wt", std::process::id())));
    a.git(&["worktree", "add", "-q", "-b", "side", tree.path()]);
    let _config = Config::opened("del", &[&a, &tree]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    // 看过一次，它才有监听
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    // 同时删 worktree 是默认勾上的
    view.update_in(cx, |v, window, cx| {
        v.ask(&Ask::Delete("side".into()), window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click("delete-ok", cx));
    cx.run_until_parked();
    assert!(!tree.0.exists());
    assert_eq!(names(&shell, cx), [a.path()]);
}

/// `n` 个提交，说明都一样。
fn long(name: &str, n: usize) -> Repo {
    let a = repo(name);
    for _ in 1..n {
        a.git(&["commit", "-q", "--allow-empty", "-m", "c"]);
    }
    a
}

#[gpui_kit::test]
fn arrows_walk_the_graph_unless_something_else_has_them(cx: &mut TestAppContext) {
    let a = long("arrows", 3);
    let _config = Config::opened("arrows", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let picked = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.selected.clone());
    let nth = |n: &str| Some(a.read_git(&["rev-parse", &format!("HEAD~{n}")]));

    // 打开就停在当前提交上
    assert_eq!(picked(cx), nth("0"));
    // 上面是工作区那一行，不是提交
    cx.simulate_keystrokes("up");
    assert_eq!(picked(cx), nth("0"));
    cx.simulate_keystrokes("down down down");
    assert_eq!(picked(cx), nth("2"));
    cx.simulate_keystrokes("up");
    assert_eq!(picked(cx), nth("1"));

    // 在输入框里是挪光标；点一下图就还给图
    cx.simulate_keystrokes("ctrl-f down");
    assert_eq!(picked(cx), nth("1"));
    let row = gpui_kit::SharedString::from(nth("2").unwrap());
    cx.update(|window, cx| window.click(row, cx));
    cx.run_until_parked();
    assert_eq!(picked(cx), nth("2"));
    cx.simulate_keystrokes("up");
    assert_eq!(picked(cx), nth("1"));

    // 右键菜单说的是右键的那一条，选中不能跟着跑
    let row = gpui_kit::SharedString::from(nth("1").unwrap());
    cx.update(|window, cx| window.right_click(row, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    assert_eq!(picked(cx), nth("1"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // 图不在眼前
    cx.simulate_keystrokes("ctrl-2 down");
    cx.run_until_parked();
    assert_eq!(picked(cx), nth("1"));
    cx.simulate_keystrokes("ctrl-1 down");
    assert_eq!(picked(cx), nth("2"));
}

#[gpui_kit::test]
fn arrows_scroll_only_as_far_as_needed(cx: &mut TestAppContext) {
    let a = long("arrows-long", 80);
    let _config = Config::opened("arrows-long", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let top = |cx: &VisualTestContext| {
        view.read_with(cx, |v, _| {
            -f32::from(v.scroll.0.borrow().base_handle.offset().y)
        })
    };
    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(top(cx), 0.);
    for _ in 0..70 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    let bottom = top(cx);
    assert!(bottom > 0.);
    // 往回走一步，那一行本来就看得见
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(top(cx), bottom);
}

#[gpui_kit::test]
fn a_merged_branch_leads_to_where_it_went_in(cx: &mut TestAppContext) {
    let a = repo("merge-to");
    a.git(&["branch", "-M", "master"]);
    a.git(&["checkout", "-q", "-b", "side"]);
    a.git(&["commit", "-q", "--allow-empty", "-m", "s"]);
    let tip = a.read_git(&["rev-parse", "HEAD"]);
    a.git(&["checkout", "-q", "master"]);
    a.git(&["merge", "-q", "--no-ff", "-m", "m", "side"]);
    let merge = a.read_git(&["rev-parse", "HEAD"]);
    for _ in 0..80 {
        a.git(&["commit", "-q", "--allow-empty", "-m", "c"]);
    }
    let _config = Config::opened("merge-to", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let target = |cx: &VisualTestContext| {
        view.read_with(cx, |v, _| {
            let crate::Load::Loaded(model) = &v.load else {
                return None;
            };
            let row = v.merge.target.as_ref()?.row;
            Some(model.commits[row].id.clone())
        })
    };
    // 停在主干上，没有可指的
    assert_eq!(target(cx), None);

    view.update(cx, |v, cx| {
        v.pick(&tip, cx);
        // 停在最上面：合并点在下面看不见的地方
        v.scroll.scroll_to_item(0, gpui_kit::ScrollStrategy::Top);
    });
    cx.run_until_parked();
    assert_eq!(target(cx), Some(merge));
    let side = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.merge_side());
    assert_eq!(side(cx), Some(crate::navigate::Side::Below));
    cx.update(|window, cx| window.click("merge-jump", cx));
    cx.run_until_parked();
    // 看得见了，按钮收起；选中的没变
    assert_eq!(side(cx), None);
    assert_eq!(view.read_with(cx, |v, _| v.selected.clone()), Some(tip));

    // 换成别的提交，标记跟着没
    let head = a.read_git(&["rev-parse", "HEAD"]);
    view.update(cx, |v, cx| v.pick(&head, cx));
    cx.run_until_parked();
    assert_eq!(target(cx), None);
}

#[gpui_kit::test]
fn the_layout_is_the_same_next_time(cx: &mut TestAppContext) {
    let (a, b) = (repo("layout-a"), repo("layout-b"));
    let _config = Config::opened("layout", &[&a, &b]);
    let (shell, cx) = window(cx);
    let widths = |view: &Entity<JkkWindow>, cx: &VisualTestContext| {
        view.read_with(cx, |v, cx| {
            let of = |s: &Entity<gpui_kit::component::resizable::ResizableState>| {
                let sizes = s.read(cx).sizes();
                sizes.iter().map(|p| f32::from(*p)).collect::<Vec<_>>()
            };
            (of(&v.side_split.state), of(&v.side_by_side.state))
        })
    };
    let first = current(&shell, cx);
    let (side, halves) = widths(&first, cx);
    assert_eq!(side[0], 260.);
    let share = |s: &[f32]| s[1] / (s[0] + s[1]);
    assert!((share(&halves) - 0.54).abs() < 0.01, "{halves:?}");
    // 只有用户拖的才记
    assert!(prefs_file::layout().pane("side").is_none());

    first.update_in(cx, |v, window, cx| {
        let (side, halves) = (v.side_split.state.clone(), v.side_by_side.state.clone());
        side.update(cx, |s, cx| {
            s.resize_panel(0, gpui_kit::px(330.), window, cx)
        });
        halves.update(cx, |s, cx| {
            s.resize_panel(0, gpui_kit::px(600.), window, cx)
        });
    });
    cx.run_until_parked();
    let (_, halves) = widths(&first, cx);
    cx.update(|window, cx| window.click("head 远程分支", cx));
    cx.update(|window, cx| window.click("head 标签", cx));
    cx.run_until_parked();

    // 第二个标签页这时才读
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    let second = current(&shell, cx);
    let (side, again) = widths(&second, cx);
    assert_eq!(side[0], 330.);
    assert!(
        (share(&again) - share(&halves)).abs() < 0.01,
        "{halves:?} {again:?}"
    );
    let folds = prefs_file::layout().folds();
    assert_eq!(
        folds.into_iter().collect::<Vec<_>>(),
        [(jkk_view::sidebar::rows::Fold::Remote, true)]
    );
}

/// 搜到的正好是已经选着的那条，滚走之后也要滚回来。
#[gpui_kit::test]
fn a_hit_that_is_already_selected_is_scrolled_back_to(cx: &mut TestAppContext) {
    let a = long("hit-again", 80);
    a.git(&["commit", "-q", "--allow-empty", "-m", "needle"]);
    let _config = Config::opened("hit-again", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let top = |cx: &VisualTestContext| {
        view.read_with(cx, |v, _| {
            -f32::from(v.scroll.0.borrow().base_handle.offset().y)
        })
    };
    // 第 0 行是工作区，当前提交在第 1 行
    let head = jkk_view::graph::model::ROW_HEIGHT;
    let away = |cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| {
            v.scroll.scroll_to_item(80, gpui_kit::ScrollStrategy::Top);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(top(cx) > head);
    };
    away(cx);
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("needle");
    cx.run_until_parked();
    assert!(top(cx) <= head);
    away(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(top(cx) <= head);
}

/// 选中的提交被改写掉之后，方向键从当前提交重新开始。
#[gpui_kit::test]
fn arrows_start_from_head_when_nothing_is_selected(cx: &mut TestAppContext) {
    let a = long("arrows-amend", 3);
    let _config = Config::opened("arrows-amend", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    a.git(&["commit", "-q", "--amend", "--allow-empty", "-m", "new"]);
    let graph = jkk_core::engine::graph::load(a.path()).unwrap();
    view.update(cx, |v, cx| {
        v.show_graph(Ok(crate::GraphModel::build(graph)), cx);
        assert_eq!(v.selected, None);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    let picked = view.read_with(cx, |v, _| v.selected.clone());
    assert_eq!(picked, Some(a.read_git(&["rev-parse", "HEAD"])));
}

fn graph_ids(view: &Entity<JkkWindow>, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| match &v.load {
        crate::Load::Loaded(m) => m.commits.iter().map(|c| c.id.clone()).collect(),
        _ => Vec::new(),
    })
}

/// 真的 SVN：初始化、交付两个本地提交成 r2、同事又提交 r3。
#[gpui_kit::test]
fn an_svn_repo_shows_both_histories_in_one_graph(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("one-graph");
    let first = svn.work("a2\n", "first");
    let second = svn.work("a3\n", "second");
    svn.deliver("both at once");
    svn.mate_commits("from a colleague");
    let local = svn.work("a4\n", "still local");
    let _config = Config::opened("one-graph", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);

    // 联网那次已经回来：r3 只有服务器上有
    let ids = graph_ids(&view, cx);
    for id in [&local, "svn:3", "svn:2", "svn:1"] {
        assert!(ids.iter().any(|i| i == id), "{id} 不在 {ids:?}");
    }
    assert!(!ids.contains(&first) && !ids.contains(&second), "{ids:?}");
    let selected = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.selected.clone());
    assert_eq!(selected(cx), Some(local));

    let detail = view.read_with(cx, |v, _| v.detail.clone());
    // 打开时还没有 SVN 历史，父提交先是基线，拉到之后要跟着换
    let parents = detail.read_with(cx, |d, _| d.parents());
    assert_eq!(parents, ["svn:2"]);
    let files = |cx: &VisualTestContext| detail.read_with(cx, |d, _| d.files());
    // r2 是我交付的：两版都在本机，改动直接看得到
    cx.update(|window, cx| window.click("svn:2", cx));
    cx.run_until_parked();
    assert_eq!(files(cx), Some(vec!["Code/A.cs".to_string()]));
    // r3 还没更新到本机：不拿别的冒充，去问服务器
    cx.update(|window, cx| window.click("svn:3", cx));
    cx.run_until_parked();
    assert_eq!(files(cx), None);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(files(cx), Some(vec!["Code/B.cs".to_string()]));

    // 收进 r2 的提交点得开，也回得去
    cx.update(|window, cx| window.click("svn:2", cx));
    cx.run_until_parked();
    let row = gpui_kit::SharedString::from(format!("delivered-{first}"));
    cx.update(|window, cx| window.click(row, cx));
    cx.run_until_parked();
    assert_eq!(selected(cx), Some(first));
    assert_eq!(files(cx), Some(vec!["Code/A.cs".to_string()]));
    cx.update(|window, cx| window.click("delivered-svn:2", cx));
    cx.run_until_parked();
    assert_eq!(selected(cx).as_deref(), Some("svn:2"));

    // 从 r2 打开文件历史：停在它带进来的提交上，不是后来那条还没交付的
    view.update(cx, |v, cx| {
        let crate::Load::Loaded(model) = &v.load else {
            panic!("没有图");
        };
        let target = jkk_view::history::target_for_svn("Code/A.cs", &model.svn["svn:2"], false);
        v.open_history(target, cx);
    });
    cx.run_until_parked();
    let opened = view.read_with(cx, |v, cx| {
        let history = v.history.as_ref().unwrap().read(cx);
        history.selected().map(|e| e.id.clone())
    });
    assert_eq!(opened, Some(second));
}

/// 检出在基线分支上：HEAD 落在 SVN 节点上，照样能定位、能用真正的提交号。
#[gpui_kit::test]
fn head_on_the_svn_baseline_is_still_found(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("head-on-base");
    svn.wc.git(&["checkout", "-q", "svn/base"]);
    let tip = svn.wc.read_git(&["rev-parse", "HEAD"]);
    let _config = Config::opened("head-on-base", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| {
        assert_eq!(v.selected.as_deref(), Some("svn:1"));
        let crate::Load::Loaded(model) = &v.load else {
            panic!("没有图");
        };
        assert_eq!(model.head_commit.as_deref(), Some(tip.as_str()));
        assert!(v.reveal(&tip, cx));
        assert_eq!(v.selected.as_deref(), Some("svn:1"));
    });
}

/// 同一个 revision 重建过基线：旧基线上还停着分支，要能定位；HEAD 在两条之间换，文件历史要重读。
#[gpui_kit::test]
fn an_older_baseline_of_a_revision_is_still_that_revision(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("two-baselines");
    let old = svn.wc.read_git(&["rev-parse", "svn/base"]);
    svn.wc.git(&["checkout", "-q", "svn/base"]);
    let again = ["commit", "-q", "--amend", "--no-edit", "--date=@1700000000"];
    svn.wc.git(&again);
    let new = svn.wc.read_git(&["rev-parse", "HEAD"]);
    assert_ne!(old, new);
    let _config = Config::opened("two-baselines", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| {
        // 同一秒提交的两条谁算「新」不一定，两条都要能定位
        for baseline in [&old, &new] {
            v.selected = None;
            assert!(v.reveal(baseline, cx));
            assert_eq!(v.selected.as_deref(), Some("svn:1"));
        }
        let target = jkk_view::history::target_for_workdir("Code/A.cs", true);
        v.open_history(target, cx);
    });
    cx.run_until_parked();
    let listed = |cx: &VisualTestContext| {
        view.read_with(cx, |v, cx| {
            let history = v.history.as_ref().unwrap().read(cx);
            history.selected().map(|e| e.id.clone())
        })
    };
    assert_eq!(listed(cx), Some(new));
    svn.wc.git(&["checkout", "-q", "work"]);
    view.update(cx, |v, cx| v.reread(cx));
    cx.run_until_parked();
    assert_eq!(listed(cx), Some(old));
}

/// 正看着的本地提交被别处交付了：详情要指出它收进了哪个 revision。
#[gpui_kit::test]
fn a_selected_commit_that_gets_delivered_points_to_its_revision(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("delivered-while-open");
    let mine = svn.work("a2\n", "mine");
    let _config = Config::opened("delivered-while-open", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let selected = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.selected.clone());
    assert_eq!(selected(cx).as_ref(), Some(&mine));
    svn.deliver("mine, delivered");
    view.update(cx, |v, cx| v.reread(cx));
    cx.run_until_parked();
    assert!(!graph_ids(&view, cx).contains(&mine));
    assert_eq!(selected(cx).as_ref(), Some(&mine));
    cx.update(|window, cx| window.click("delivered-svn:2", cx));
    cx.run_until_parked();
    assert_eq!(selected(cx).as_deref(), Some("svn:2"));
}

/// 在外面更新过、还没跟进：横幅说清楚，把那些文件提交成自己的之前要问。
#[gpui_kit::test]
fn content_from_svn_is_not_committed_as_mine_without_asking(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("guard");
    let _config = Config::opened("guard", &[&svn.wc]);
    // 自动跟进会先把它们收进基线，轮不到问
    svn_flow::auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| v.go_to(Page::Changes, cx));
    cx.run_until_parked();
    let banner = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.svn_banner());
    assert_eq!(banner(cx), None);

    let local = view.read_with(cx, |v, _| v.local.clone());
    let head = || svn.wc.read_git(&["log", "-1", "--format=%s"]);
    let commit = |message: &str, cx: &mut VisualTestContext| {
        local.update(cx, |l, cx| l.refresh(cx));
        cx.run_until_parked();
        local.update_in(cx, |l, window, cx| {
            let draft = Draft {
                subject: message.into(),
                ..Draft::default()
            };
            l.restore_draft(draft, window, cx);
            l.commit_now(window, cx);
        });
        cx.run_until_parked();
    };

    // 刚更新完就提交，横幅还没跟上，也要问
    svn.mate_commits("theirs");
    svn.update();
    svn.wc.git(&["add", "Code/B.cs"]);
    commit("not mine", cx);
    assert!(dialog_open(cx));
    assert_ne!(head(), "not mine");
    cx.update(|window, cx| window.click("confirm-cancel", cx));
    cx.run_until_parked();
    assert!(!dialog_open(cx) && head() != "not mine");

    view.update(cx, |v, cx| v.check_svn(false, cx));
    cx.run_until_parked();
    assert!(banner(cx).unwrap().title.contains("1 个文件有新内容"));
    cx.update(|window, cx| window.click("svn-more", cx));
    cx.run_until_parked();

    // 只提交自己的：不问
    svn.wc.git(&["reset", "-q"]);
    svn.wc.write("Code/A.cs", b"mine\n");
    svn.wc.git(&["add", "Code/A.cs"]);
    commit("mine", cx);
    assert!(!dialog_open(cx));
    assert_eq!(head(), "mine");

    // 知道后果，仍然提交
    svn.wc.git(&["add", "Code/B.cs"]);
    commit("on purpose", cx);
    cx.update(|window, cx| window.click("confirm-ok", cx));
    cx.run_until_parked();
    assert_eq!(head(), "on purpose");
}

/// 别处同步完了没有文件事件，也会自己发现。
#[gpui_kit::test]
fn a_banner_about_a_running_sync_goes_away_by_itself(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("lock-poll");
    let lock = svn_lock::acquire(svn.wc.path(), "op").unwrap();
    let _config = Config::opened("lock-poll", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let banner = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.svn_banner());
    assert!(banner(cx).unwrap().title.contains("正在进行"));
    drop(lock);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(banner(cx), None);
}

/// 切到别的标签页也算离开：之后窗口再失去焦点，已经轮不到这个仓库了。
#[gpui_kit::test]
fn switching_tabs_records_the_mark_for_the_repo_left_behind(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("tab-mark");
    let other = repo("tab-mark-other");
    let _config = Config::opened("tab-mark", &[&svn.wc, &other]);
    let (shell, cx) = window(cx);
    let mark = svn_follow_mark::mark_path(svn.wc.path());
    let _ = std::fs::remove_file(&mark);
    shell.update_in(cx, |s, window, cx| s.activate(1, window, cx));
    cx.run_until_parked();
    assert!(mark.exists());
}
