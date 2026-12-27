//! 窗口里的操作：开一个测试窗口，真的按键，看标签页、命令窗口、设置框、搜提交怎么变。
#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use std::path::PathBuf;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Entity, Focusable as _, TestAppContext, VisualTestContext,
};
use jkk_core::engine::app_settings::{self, AppSettings};
use jkk_core::engine::session::{self, Session};

use super::Shell;
use crate::checkout::Target;
use crate::ops::Op;
use crate::sidebar::Ask;
use crate::test_repo::Repo;
use crate::{prefs_file, JkkWindow};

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
    cx.simulate_keystrokes("enter");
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
