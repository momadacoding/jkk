//! 几处小地方：复制的反馈、没看过的标签页、merge driver 的横幅、命令窗口里的 SVN。

use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::TestAppContext;
use jkk_view::changes::selection::Section;
use jkk_view::shell::palette::{Act, Entry};

use super::{current, repo, window, Config};
use crate::copied;
use crate::test_repo::{Repo, SvnRepo};

/// `b` 的当前分支跟踪一个本地「远程」，远程上多一个提交，`b` 还不知道。
fn behind(name: &str) -> (Repo, Repo) {
    let (origin, b) = (repo(&format!("{name}-origin")), repo(name));
    b.git(&["branch", "-M", "main"]);
    origin.git(&["branch", "-M", "main"]);
    b.git(&["remote", "add", "origin", origin.path()]);
    b.git(&["fetch", "-q", "origin"]);
    b.git(&["reset", "-q", "--hard", "origin/main"]);
    b.git(&["branch", "-q", "--set-upstream-to=origin/main"]);
    origin.write("a.txt", b"2\n");
    origin.commit();
    // 刚才那次 fetch 不算数，不然要等满一个间隔
    let _ = std::fs::remove_file(b.0.join(".git/FETCH_HEAD"));
    (origin, b)
}

#[gpui_kit::test]
fn a_tab_never_looked_at_is_fetched_and_shows_how_far_behind(cx: &mut TestAppContext) {
    let a = repo("unseen-a");
    let (_origin, b) = behind("unseen-b");
    let _config = Config::opened("unseen", &[&a, &b]);
    let (shell, cx) = window(cx);
    let known = |cx: &gpui_kit::VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let found = s.unseen.get(b.path())?.upstream.as_ref()?;
            Some((found.branch.clone(), found.behind))
        })
    };
    // 一打开不连远程
    assert_eq!(known(cx), None);
    cx.executor().advance_clock(Duration::from_secs(61));
    cx.run_until_parked();
    assert_eq!(known(cx), Some(("main".to_string(), 1)));
    // 问的时候关掉的不留下
    shell.update(cx, |s, cx| {
        let nothing = crate::unseen::Unseen {
            upstream: None,
            fetched: None,
        };
        s.took_unseen("/closed".to_string(), nothing, cx);
    });
    assert!(shell.read_with(cx, |s, _| !s.unseen.contains_key("/closed")));
    // 还是没读整个仓库
    let unread = shell.read_with(cx, |s, _| s.tabs.list()[1].view.is_none());
    assert!(unread);
}

/// 扫得慢的仓库：文件变化等间隔，自己的操作不等，最后一次变化不会漏。
#[gpui_kit::test]
fn slow_scans_are_spaced_out_but_not_for_my_own_actions(cx: &mut TestAppContext) {
    let a = repo("pace");
    let _config = Config::opened("pace", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let local = view.read_with(cx, |v, _| v.local.clone());
    let nudge = view.read_with(cx, |v, _| v.nudge.clone()).unwrap();
    let count = |cx: &gpui_kit::VisualTestContext| local.read_with(cx, |l, _| l.count());
    assert_eq!(count(cx), Some(0));
    let slow = |cx: &mut gpui_kit::VisualTestContext| {
        local.update(cx, |l, cx| l.last_read_took(Duration::from_secs(8), cx));
    };

    // 间隔里来的变化先不扫，到点扫一遍
    slow(cx);
    a.write("b.txt", b"1\n");
    nudge.watched();
    cx.run_until_parked();
    assert_eq!(count(cx), Some(0));
    cx.executor().advance_clock(Duration::from_secs(7));
    cx.run_until_parked();
    assert_eq!(count(cx), Some(0));
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(count(cx), Some(1));

    // 自己的操作立刻扫，之前等着的那次跟着取消
    slow(cx);
    a.write("c.txt", b"1\n");
    nudge.watched();
    cx.run_until_parked();
    assert_eq!(count(cx), Some(1));
    assert!(local.read_with(cx, |l, _| l.paced()));
    // 扫描一开始就取消：留着的话会在扫描中途到点，扫完马上又来一遍
    local.update(cx, |l, cx| {
        l.refresh(cx);
        assert!(!l.paced());
    });
    cx.run_until_parked();
    assert_eq!(count(cx), Some(2));

    // 正在扫的时候来的变化：扫完要接着定下一次，不能一直攒着
    local.update(cx, |l, cx| {
        l.refresh(cx);
        l.files_changed(cx);
        assert!(!l.paced(), "还在读，读完再定");
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(!local.read_with(cx, |l, cx| l.owes_a_read(cx)));

    // 换仓库：定好的那次一起丢掉
    slow(cx);
    nudge.watched();
    cx.run_until_parked();
    let path = a.path().to_string();
    cx.update(|window, cx| {
        local.update(cx, |l, cx| {
            assert!(l.paced());
            // 关掉仓库不会再读，只能靠它自己清
            l.set_repo(None, window, cx);
            assert!(!l.paced() && !l.owes_a_read(cx));
            l.set_repo(Some(path), window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(count(cx), Some(2));

    // 提交、暂存走的通知也算自己的操作
    slow(cx);
    a.write("d.txt", b"1\n");
    nudge.changed();
    cx.run_until_parked();
    assert_eq!(count(cx), Some(3));
}

#[gpui_kit::test]
fn copying_says_so_for_a_moment(cx: &mut TestAppContext) {
    let _config = Config::new("copied");
    let (_shell, cx) = window(cx);
    let said = |cx: &mut gpui_kit::VisualTestContext| cx.update(|_, cx| copied::said(cx));
    let wait = |ms, cx: &mut gpui_kit::VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    cx.update(|_, cx| copied::copy("路径", "a.txt\nb.txt".to_string(), cx));
    assert_eq!(said(cx).as_deref(), Some("已复制路径 a.txt"));
    let text = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(text.as_deref(), Some("a.txt\nb.txt"));
    // 紧接着又复制一次：上一次的计时不能把它收掉
    wait(1000, cx);
    cx.update(|_, cx| copied::copy("分支名", "main".to_string(), cx));
    wait(1000, cx);
    assert_eq!(said(cx).as_deref(), Some("已复制分支名 main"));
    wait(1000, cx);
    assert_eq!(said(cx), None);
}

#[gpui_kit::test]
fn a_missing_merge_driver_is_said_on_top_until_it_is_set_up(cx: &mut TestAppContext) {
    let a = Repo::new("driver");
    a.write(".gitattributes", b"*.unity merge=jkk-test-yaml\n");
    a.write("main.unity", b"1\n");
    a.commit();
    let _config = Config::opened("driver", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let titles = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| {
            let notes = v.drivers.notes.iter();
            notes.map(|n| n.title.clone()).collect::<Vec<_>>()
        })
    };
    let said = titles(cx);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("jkk-test-yaml"));
    // 展开之后能复制示例
    cx.update(|window, cx| window.click("driver-more", cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click(("driver-copy", 0_usize), cx));
    let text = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert!(text.is_some_and(|t| t.contains("[merge \"jkk-test-yaml\"]")));

    a.git(&["config", "merge.jkk-test-yaml.driver", "true"]);
    view.update(cx, |v, cx| v.check_drivers(cx));
    cx.run_until_parked();
    assert!(titles(cx).is_empty());
}

/// 在这里暂存不会引出一次重读图，横幅也要跟上。
#[gpui_kit::test]
fn staging_the_first_file_that_needs_the_driver_brings_the_warning(cx: &mut TestAppContext) {
    let a = Repo::new("driver-stage");
    a.write(".gitattributes", b"*.unity merge=jkk-test-yaml\n");
    a.commit();
    a.write("main.unity", b"1\n");
    let _config = Config::opened("driver-stage", &[&a]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    let count = |cx: &gpui_kit::VisualTestContext| view.read_with(cx, |v, _| v.drivers.notes.len());
    assert_eq!(count(cx), 0);
    let local = view.read_with(cx, |v, _| v.local.clone());
    let paths = vec!["main.unity".to_string()];
    local.update_in(cx, |l, window, cx| {
        l.act(Section::Unstaged, paths, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(count(cx), 1);
}

#[gpui_kit::test]
fn the_palette_offers_svn_only_in_an_svn_repo(cx: &mut TestAppContext) {
    let (svn, git) = (SvnRepo::new("palette-svn"), repo("palette-git"));
    let _config = Config::opened("palette-svn", &[&svn.wc, &git]);
    let (shell, cx) = window(cx);
    let svn_entries = |cx: &gpui_kit::VisualTestContext| {
        let list: Vec<Entry> = current(&shell, cx).read_with(cx, |v, cx| v.palette_entries(cx));
        let list = list.into_iter().filter(|e| e.act == Act::SvnUpdate);
        list.map(|e| e.blocked).collect::<Vec<_>>()
    };
    assert_eq!(svn_entries(cx), [None]);
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    assert!(svn_entries(cx).is_empty());
}
