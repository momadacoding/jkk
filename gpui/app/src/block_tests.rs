//! 按块暂存：在真窗口里点块上的按钮。

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jkk_view::diff::prefs::DiffPrefs;

use super::{current, window, Config};
use crate::local_changes::LocalChanges;
use crate::pages::Page;
use crate::test_repo::Repo;

/// 40 行的文件，改了第 `at` 行。
fn text(at: &[usize]) -> String {
    let line = |n| match at.contains(&n) {
        true => format!("changed {n}\n"),
        false => format!("{n}\n"),
    };
    (1..=40).map(line).collect()
}

fn opened(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("a.txt", text(&[]).as_bytes());
    repo.write("b.txt", b"1\n");
    repo.commit();
    repo.write("a.txt", text(&[2, 20, 39]).as_bytes());
    repo.write("b.txt", b"2\n");
    repo
}

fn changes(cx: &mut TestAppContext) -> (Entity<LocalChanges>, &mut VisualTestContext) {
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    view.update(cx, |v, cx| v.go_to(Page::Changes, cx));
    cx.run_until_parked();
    (view.read_with(cx, |v, _| v.local.clone()), cx)
}

fn blocks(local: &Entity<LocalChanges>, cx: &VisualTestContext) -> usize {
    local.read_with(cx, |l, cx| l.pane().read(cx).blocks().len())
}

/// 按真的鼠标点：按钮画在格子外面，要确认点得到。
fn click(ix: usize, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("block", ix), cx);
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn clicking_a_block_stages_only_it_and_stays_on_the_file(cx: &mut TestAppContext) {
    let repo = opened("block-stage");
    let _config = Config::opened("block-stage", &[&repo]);
    let (local, cx) = changes(cx);
    assert_eq!(blocks(&local, cx), 3);
    click(1, cx);
    let staged = |repo: &Repo| repo.read_git(&["show", ":a.txt"]) + "\n";
    assert_eq!(staged(&repo), text(&[20]));
    // 还在看这个文件，剩下两块
    assert_eq!(blocks(&local, cx), 2);
    click(1, cx);
    click(0, cx);
    assert_eq!(staged(&repo), text(&[2, 20, 39]));
    // 全进去了就去下一个文件
    assert_eq!(blocks(&local, cx), 1);
    click(0, cx);
    assert_eq!(repo.read_git(&["show", ":b.txt"]), "2");

    // 未暂存的没有了，看的是已暂存的第一个文件：同样的按钮现在是拿出来
    assert_eq!(blocks(&local, cx), 3);
    click(0, cx);
    assert_eq!(staged(&repo), text(&[20, 39]));
}

#[gpui_kit::test]
fn the_buttons_are_clickable_side_by_side_and_in_a_whole_file(cx: &mut TestAppContext) {
    let repo = opened("block-modes");
    let _config = Config::opened("block-modes", &[&repo]);
    let (local, cx) = changes(cx);
    for (split, full_file, wrap) in [(true, false, false), (false, true, true)] {
        let prefs = DiffPrefs {
            split,
            full_file,
            wrap,
            ..DiffPrefs::default()
        };
        local.update(cx, |l, cx| {
            let pane = l.pane().clone();
            pane.update(cx, |p, cx| p.set_prefs(prefs, cx));
        });
        cx.run_until_parked();
        assert_eq!(blocks(&local, cx), 3, "{prefs:?}");
        click(0, cx);
        let staged = repo.read_git(&["show", ":a.txt"]) + "\n";
        assert_eq!(staged, text(&[2]), "{prefs:?}");
        repo.git(&["reset", "-q"]);
        local.update(cx, |l, cx| l.refresh(cx));
        cx.run_until_parked();
    }
}

/// 分栏时第一行是删除的块，按钮挂在左半边那一格上，也要画到最右边。
#[gpui_kit::test]
fn a_block_that_starts_with_a_deletion_works_side_by_side(cx: &mut TestAppContext) {
    let repo = opened("block-first");
    repo.write("a.txt", text(&[1]).as_bytes());
    let _config = Config::opened("block-first", &[&repo]);
    let (local, cx) = changes(cx);
    let prefs = DiffPrefs {
        split: true,
        ..DiffPrefs::default()
    };
    local.update(cx, |l, cx| {
        l.pane().clone().update(cx, |p, cx| p.set_prefs(prefs, cx));
    });
    cx.run_until_parked();
    let middle = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("block", 0_usize)).bounds().center().x > window.viewport_size().width / 2.
    });
    assert!(middle, "按钮应在右半边");
    click(0, cx);
    let staged = repo.read_git(&["show", ":a.txt"]) + "\n";
    assert_eq!(staged, text(&[1]));
}

/// 写完到重新读出来之间，按钮还在眼前：这时再点不能再来一遍。
#[gpui_kit::test]
fn clicking_again_before_the_new_diff_arrives_does_nothing(cx: &mut TestAppContext) {
    let repo = opened("block-again");
    let _config = Config::opened("block-again", &[&repo]);
    let (local, cx) = changes(cx);
    local.update(cx, |l, cx| {
        l.pane().clone().update(cx, |p, cx| {
            p.click_block(1, cx);
            p.click_block(1, cx);
        });
    });
    cx.run_until_parked();
    let staged = repo.read_git(&["show", ":a.txt"]) + "\n";
    assert_eq!(staged, text(&[20]));
    let error = local.read_with(cx, |l, _| l.error().map(str::to_string));
    assert_eq!(error, None);
}

#[gpui_kit::test]
fn a_block_that_changed_on_disk_says_so(cx: &mut TestAppContext) {
    let repo = opened("block-stale");
    let _config = Config::opened("block-stale", &[&repo]);
    let (local, cx) = changes(cx);
    repo.write("a.txt", format!("new\n{}", text(&[2, 20, 39])).as_bytes());
    local.update(cx, |l, cx| {
        l.pane().clone().update(cx, |p, cx| p.click_block(2, cx));
    });
    cx.run_until_parked();
    let error = local.read_with(cx, |l, _| l.error().map(str::to_string));
    assert!(error.is_some_and(|e| e.contains("什么都没做")));
    assert_eq!(repo.read_git(&["diff", "--cached", "--name-only"]), "");
}
