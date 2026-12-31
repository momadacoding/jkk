//! 托盘、快捷键、提醒和窗口合在一起的样子。系统那一侧是假的。

use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jkk_core::engine::app_settings::{self, AppSettings};
use jkk_view::svn::auto::Skip;

use super::super::Shell;
use super::{current, dialog_open, repo, window, Config};
use crate::desktop::tests::Fake;
use crate::desktop::{self, Desktop, Event, Sender};
use crate::prefs_file;
use crate::single_instance::Handover;

fn start(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (Rc<Fake>, Sender) {
    let fake = Rc::new(Fake::default());
    fake.front.set(true);
    let (sender, events) = desktop::channel();
    let (native, shell) = (fake.clone(), shell.downgrade());
    let handle = cx.update(|window, _| window.window_handle());
    cx.cx
        .update(|cx| desktop::start(handle, shell, Some(native), events, cx));
    (fake, sender)
}

#[gpui_kit::test]
fn closing_hides_to_the_tray_only_when_the_window_can_be_found_again(cx: &mut TestAppContext) {
    let _config = Config::new("tray");
    let (shell, cx) = window(cx);
    let (fake, sender) = start(&shell, cx);
    assert!(!cx.simulate_close());
    assert!(fake.hidden.get());

    sender.send(Event::Show);
    cx.run_until_parked();
    assert!(!fake.hidden.get());

    // 托盘没建出来
    fake.no_tray.set(true);
    assert!(cx.simulate_close());
    fake.no_tray.set(false);
    // 用户关掉了这一项
    let path = prefs_file::settings().unwrap();
    let off = AppSettings {
        close_to_tray: false,
        ..Default::default()
    };
    app_settings::save_to(&path, &off).unwrap();
    assert!(cx.simulate_close());
    assert!(!fake.hidden.get());
}

#[gpui_kit::test]
fn the_shortcut_toggles_and_a_later_start_opens_its_repo(cx: &mut TestAppContext) {
    let (a, b) = (repo("hand-a"), repo("hand-b"));
    let _config = Config::opened("hand", &[&a]);
    let (shell, cx) = window(cx);
    let (fake, sender) = start(&shell, cx);
    assert_eq!(*fake.on.borrow(), ["Ctrl+Alt+J"]);
    let press = |cx: &mut VisualTestContext| {
        sender.send(Event::Toggle);
        cx.run_until_parked();
        fake.hidden.get()
    };
    assert!(press(cx));
    assert!(!press(cx));
    // 被别的窗口挡着时是呼出，不是藏
    fake.front.set(false);
    assert!(!press(cx));

    fake.hidden.set(true);
    sender.send(Event::Started(Handover {
        repo: Some(b.path().to_string()),
        perf: true,
    }));
    cx.run_until_parked();
    assert!(!fake.hidden.get());
    shell.read_with(cx, |s, _| {
        assert_eq!(s.tabs.active().unwrap().path, b.path());
        assert!(s.note.as_ref().unwrap().contains("--perf"));
    });
}

#[gpui_kit::test]
fn a_later_start_opens_its_repo_even_when_there_is_no_tray(cx: &mut TestAppContext) {
    let (a, b) = (repo("bare-a"), repo("bare-b"));
    let _config = Config::opened("bare", &[&a]);
    let (shell, cx) = window(cx);
    let (sender, events) = desktop::channel();
    let (handle, weak) = (
        cx.update(|window, _| window.window_handle()),
        shell.downgrade(),
    );
    cx.cx
        .update(|cx| desktop::start(handle, weak, None, events, cx));
    sender.send(Event::Started(Handover {
        repo: Some(b.path().to_string()),
        perf: false,
    }));
    cx.run_until_parked();
    let active = shell.read_with(cx, |s, _| s.tabs.active().unwrap().path.clone());
    assert_eq!(active, b.path());
}

#[gpui_kit::test]
fn a_recorded_shortcut_takes_effect_once_saved(cx: &mut TestAppContext) {
    let _config = Config::new("record");
    let (shell, cx) = window(cx);
    let (fake, _sender) = start(&shell, cx);
    let recording = |cx: &mut VisualTestContext| cx.read_global(|d: &Desktop, _| d.recording);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    cx.update(|window, cx| window.click("record-shortcut", cx));
    cx.run_until_parked();
    assert!(recording(cx));
    // 单键不收，接着录；录的时候 Enter、Esc 不碰设置框
    cx.simulate_keystrokes("k enter");
    assert!(recording(cx) && dialog_open(cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!recording(cx) && dialog_open(cx));

    cx.update(|window, cx| window.click("record-shortcut", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-shift-k");
    cx.run_until_parked();
    assert!(!recording(cx));
    // 还没保存，生效的是原来那个
    assert_eq!(*fake.on.borrow(), ["Ctrl+Alt+J"]);
    cx.update(|window, cx| window.click("settings-save", cx));
    cx.run_until_parked();
    assert!(!dialog_open(cx));
    assert_eq!(*fake.on.borrow(), ["Ctrl+Shift+K"]);
    let saved = app_settings::load_from(&prefs_file::settings().unwrap());
    assert_eq!(saved.show_shortcut.as_deref(), Some("Ctrl+Shift+K"));
}

#[gpui_kit::test]
fn a_blocked_repo_is_marked_until_its_tab_is_closed(cx: &mut TestAppContext) {
    let a = repo("blocked");
    let _config = Config::opened("blocked", &[&a]);
    let (shell, cx) = window(cx);
    let (fake, _sender) = start(&shell, cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| {
        v.svn_state.facts.skip = Some(Skip {
            message: "重放有冲突".into(),
            conflict: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(fake
        .reason
        .borrow()
        .as_ref()
        .unwrap()
        .contains("重放有冲突"));
    // 人正看着窗口：不闪，切走时补上，只补一次
    assert_eq!(fake.flashes.get(), 0);
    for _ in 0..2 {
        cx.update(|_, cx| desktop::on_blur(cx));
        cx.run_until_parked();
        assert_eq!(fake.flashes.get(), 1);
    }
    shell.update_in(cx, |s, window, cx| s.close(0, window, cx));
    cx.run_until_parked();
    assert_eq!(*fake.reason.borrow(), None);
}
