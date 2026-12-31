//! 侧边栏读到的东西，以及每种行给出什么动作。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

// 不用 `super::*`：它带进来的 gpui `test` 宏会让 `#[test]` 展开失败
use super::{double_click, menu_items, quick, read, Action, SidebarEvent};
use crate::checkout::Target;
use crate::ops::Op;
use crate::test_repo::Repo;
use jkk_core::engine::graph;
use jkk_view::graph::model::GraphModel;
use jkk_view::sidebar::rows::{build, Fold, Folds, Row, RowKind};

fn all_rows(repo: &Repo) -> Vec<Row> {
    let info = read(repo.path()).unwrap();
    let g = GraphModel::build(graph::load(repo.path()).unwrap());
    let open = Folds::from([(Fold::Remote, true), (Fold::Tags, true)]);
    build(&info, &g.refs, &g.commits, repo.path(), &open, "")
}

fn row<'a>(rows: &'a [Row], label: &str) -> &'a Row {
    rows.iter()
        .find(|r| r.label == label && !matches!(r.kind, RowKind::Head { .. }))
        .unwrap()
}

#[test]
fn a_real_repo_fills_every_part() {
    let repo = Repo::new("side-all");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.git(&["branch", "-M", "main"]);
    repo.git(&["branch", "feat/x"]);
    repo.git(&["tag", "-a", "-m", "t", "v1"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let wt = repo.0.join("wt");
    repo.git(&["worktree", "add", "-q", wt.to_str().unwrap(), "feat/x"]);
    repo.write("a.txt", b"2\n");
    repo.git(&["stash", "push", "-q", "-m", "改到一半"]);

    let rows = all_rows(&repo);
    assert!(matches!(
        row(&rows, "main").kind,
        RowKind::Branch { current: true, .. }
    ));
    assert!(matches!(
        row(&rows, "origin/main").kind,
        RowKind::Remote { .. }
    ));
    // 附注 tag 要指到提交上，不是 tag 对象，否则在图上定位不到
    let head = repo.read_git(&["rev-parse", "HEAD"]);
    assert!(matches!(&row(&rows, "v1").kind, RowKind::Tag { hash } if *hash == head));
    assert!(matches!(
        &row(&rows, "wt").kind,
        RowKind::Worktree { branch, current: false, .. } if branch == "feat/x"
    ));
    assert!(matches!(
        row(&rows, "改到一半").kind,
        RowKind::Stash { index: 0, .. }
    ));
    let current = rows
        .iter()
        .filter(|r| matches!(r.kind, RowKind::Worktree { current: true, .. }));
    assert_eq!(current.count(), 1);
}

#[test]
fn a_detached_head_and_an_empty_repo_are_readable() {
    let repo = Repo::new("side-detached");
    assert!(read(repo.path()).unwrap().head.is_some());
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.git(&["checkout", "-q", "--detach"]);
    assert_eq!(read(repo.path()).unwrap().head, None);
}

#[test]
fn double_click_and_menu_never_offer_a_switch_to_where_we_already_are() {
    let repo = Repo::new("side-actions");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.git(&["branch", "-M", "main"]);
    repo.git(&["branch", "side"]);
    repo.git(&["tag", "v1"]);
    repo.git(&["update-ref", "refs/remotes/origin/x", "HEAD"]);
    let rows = all_rows(&repo);
    let target = |label: &str| match double_click(row(&rows, label)) {
        Some(SidebarEvent::Do(Op::Checkout(t))) => Some(t),
        _ => None,
    };
    assert_eq!(target("main"), None);
    assert_eq!(target("side"), Some(Target::Branch("side".into())));
    assert_eq!(target("v1"), Some(Target::Tag("v1".into())));
    assert_eq!(target("origin/x"), None);

    let first = |label: &str| {
        let item = menu_items(row(&rows, label)).remove(0);
        (item.disabled, item.action)
    };
    assert!(first("main").0);
    assert_eq!(
        first("origin/x"),
        (
            false,
            Action::Do(Op::Checkout(Target::Remote("origin/x".into())))
        )
    );
    // 当前分支不能删，但可以改名
    let disabled = |label: &str| -> Vec<String> {
        let items = menu_items(row(&rows, label));
        let off = items.into_iter().filter(|i| i.disabled);
        off.map(|i| i.label).collect()
    };
    assert_eq!(disabled("main"), ["切换到 main", "删除…"]);
    assert!(disabled("side").is_empty());
    let here = rows
        .iter()
        .find(|r| matches!(r.kind, RowKind::Worktree { .. }))
        .unwrap();
    assert!(double_click(here).is_none());
    assert!(menu_items(here)[0].disabled);
}

#[test]
fn a_stash_menu_carries_that_very_stash() {
    let repo = Repo::new("side-stash");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.write("a.txt", b"2\n");
    repo.git(&["stash", "push", "-q", "-m", "改到一半"]);
    let hash = repo.read_git(&["rev-parse", "stash@{0}"]);
    let rows = all_rows(&repo);
    let items = menu_items(row(&rows, "改到一半"));
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(
        labels,
        ["取回，保留这条", "取回并删除这条", "删除（可撤销）"]
    );
    assert!(matches!(
        &items[0].action,
        Action::Merge(Op::StashApply(s)) if s.hash == hash
    ));
    assert!(matches!(
        &items[1].action,
        Action::Merge(Op::StashPop(s)) if s.hash == hash
    ));
    // 说明要是原样的：撤销时照它放回去
    assert!(matches!(
        &items[2].action,
        Action::Do(Op::StashDrop(s)) if s.hash == hash && s.message.ends_with(": 改到一半")
    ));
}

#[test]
fn the_buttons_on_a_row_leave_out_what_cannot_be_done() {
    let repo = Repo::new("side-quick");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.git(&["branch", "-M", "main"]);
    let wt = repo.0.join("wt");
    repo.git(&["worktree", "add", "-q", "-b", "x", wt.to_str().unwrap()]);
    repo.write("a.txt", b"2\n");
    repo.git(&["stash", "push", "-q", "-m", "改到一半"]);
    let rows = all_rows(&repo);
    let labels = |row: &Row| {
        let items = menu_items(row);
        let picked = quick(row, &items).into_iter();
        picked.map(|(_, _, i)| i.label.clone()).collect::<Vec<_>>()
    };
    assert_eq!(labels(row(&rows, "wt")), ["在标签页打开", "删除…"]);
    assert_eq!(
        labels(row(&rows, "改到一半")),
        ["取回，保留这条", "删除（可撤销）"]
    );
    // 正开着的主工作区：打不开第二次，也删不掉
    let here = rows
        .iter()
        .find(|r| matches!(r.kind, RowKind::Worktree { current: true, .. }));
    assert!(labels(here.unwrap()).is_empty());
    assert!(labels(row(&rows, "main")).is_empty());
}
