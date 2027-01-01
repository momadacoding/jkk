//! 本机没有记下的 revision，改动从 SVN 服务器读。

use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, SharedString, TestAppContext, VisualTestContext};

use super::{current, window, Config};
use crate::detail::DetailView;
use crate::test_repo::SvnRepo;

fn opened<'a>(
    svn: &SvnRepo,
    cx: &'a mut TestAppContext,
) -> (Entity<DetailView>, &'a mut VisualTestContext) {
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.repo_path()).as_deref(),
        Some(svn.wc.path())
    );
    (view.read_with(cx, |v, _| v.detail.clone()), cx)
}

fn click(id: &str, cx: &mut VisualTestContext) {
    let id = SharedString::from(id.to_string());
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    cx.run_until_parked();
}

/// 等过那一小会儿，服务器也答了。
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn files(detail: &Entity<DetailView>, cx: &VisualTestContext) -> Option<Vec<String>> {
    detail.read_with(cx, |d, _| d.files())
}

fn open(detail: &Entity<DetailView>, path: &str, cx: &mut VisualTestContext) -> String {
    detail.update(cx, |d, cx| d.click_file(path, cx));
    cx.run_until_parked();
    detail.read_with(cx, |d, cx| d.pane_text(cx))
}

#[gpui_kit::test]
fn a_colleagues_revision_is_read_from_the_server(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-server");
    svn.mate_writes("Code/A.cs", "from mate\n");
    svn.mate_writes("Code/Art/图 1.prefab", "prefab\n");
    let _config = Config::opened("rev-server", &[&svn.wc]);
    let (detail, cx) = opened(&svn, cx);

    // 路过不问：停下来的那个才问
    click("svn:2", cx);
    click("svn:3", cx);
    assert_eq!(files(&detail, cx), None);
    settle(cx);
    assert_eq!(
        files(&detail, cx),
        Some(vec!["Code/Art/图 1.prefab".to_string()])
    );
    // git 不管的文件一样看得到内容，只是没有 git 的历史
    let text = detail.read_with(cx, |d, cx| d.pane_text(cx));
    assert!(text.contains("+prefab"), "{text}");
    let history =
        |path: &str, cx: &VisualTestContext| detail.read_with(cx, |d, _| d.history_of(path));
    assert!(matches!(history("Code/Art/图 1.prefab", cx), Some(Err(_))));

    click("svn:2", cx);
    settle(cx);
    let text = open(&detail, "Code/A.cs", cx);
    assert!(
        text.contains("-a1") && text.contains("+from mate"),
        "{text}"
    );
    assert_eq!(history("Code/A.cs", cx), Some(Ok(())));
}

#[gpui_kit::test]
fn files_git_does_not_manage_are_one_click_away(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-all");
    svn.work("a2\n", "mine");
    svn.deliver("mine");
    svn.work("a3\n", "again");
    svn.deliver("again");
    let _config = Config::opened("rev-all", &[&svn.wc]);
    let (detail, cx) = opened(&svn, cx);
    // 前后两版本机都有：不用等，也不联网
    click("svn:2", cx);
    assert_eq!(files(&detail, cx), Some(vec!["Code/A.cs".to_string()]));
    let local = detail.read_with(cx, |d, cx| d.pane_text(cx));

    click("svn-all-files", cx);
    assert_eq!(files(&detail, cx), Some(vec!["Code/A.cs".to_string()]));
    let server = detail.read_with(cx, |d, cx| d.pane_text(cx));
    assert!(server.contains("-a1") && server.contains("+a2"), "{server}");
    assert_eq!(server, local);

    // 换回来
    click("svn-all-files", cx);
    assert_eq!(files(&detail, cx), Some(vec!["Code/A.cs".to_string()]));

    // 换过去之后断网了：本机看得到的还得回得去
    click("svn-all-files", cx);
    std::fs::rename(svn.root.join("repo"), svn.root.join("away")).unwrap();
    click("svn:3", cx);
    settle(cx);
    assert!(detail.read_with(cx, |d, _| d.failure().is_some()));
    click("svn-all-files", cx);
    assert_eq!(files(&detail, cx), Some(vec!["Code/A.cs".to_string()]));
}

#[gpui_kit::test]
fn an_unreachable_server_says_so_and_can_be_asked_again(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-offline");
    svn.mate_writes("Code/A.cs", "one\n");
    svn.mate_writes("Code/A.cs", "two\n");
    let _config = Config::opened("rev-offline", &[&svn.wc]);
    let (detail, cx) = opened(&svn, cx);
    let (repo, away) = (svn.root.join("repo"), svn.root.join("away"));
    std::fs::rename(&repo, &away).unwrap();
    click("svn:3", cx);
    settle(cx);
    assert!(detail.read_with(cx, |d, _| d.failure().is_some()));

    std::fs::rename(&away, &repo).unwrap();
    click("svn-changes-retry", cx);
    assert_eq!(files(&detail, cx), Some(vec!["Code/A.cs".to_string()]));
    let text = detail.read_with(cx, |d, cx| d.pane_text(cx));
    assert!(text.contains("-one") && text.contains("+two"), "{text}");
}

#[gpui_kit::test]
fn a_file_that_failed_to_load_is_read_again_on_the_next_click(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-file-retry");
    std::fs::create_dir_all(svn.root.join("mate/Code")).unwrap();
    std::fs::write(svn.root.join("mate/Code/A.cs"), "a2\n").unwrap();
    svn.mate_writes("Code/B.cs", "b1\n");
    let _config = Config::opened("rev-file-retry", &[&svn.wc]);
    let (detail, cx) = opened(&svn, cx);
    click("svn:2", cx);
    settle(cx);
    let listed = ["Code/A.cs", "Code/B.cs"].map(str::to_string);
    assert_eq!(files(&detail, cx), Some(listed.to_vec()));
    let (repo, away) = (svn.root.join("repo"), svn.root.join("away"));
    std::fs::rename(&repo, &away).unwrap();
    let text = open(&detail, "Code/B.cs", cx);
    assert!(text.contains("读取改动失败"), "{text}");
    std::fs::rename(&away, &repo).unwrap();
    let text = open(&detail, "Code/B.cs", cx);
    assert!(text.contains("+b1"), "{text}");
}

#[gpui_kit::test]
fn a_rename_says_where_it_came_from(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("rev-rename");
    svn.svn(&["mv", "-q", "Code/A.cs", "Code/Z.cs"]);
    svn.svn(&["commit", "-q", "-m", "moved"]);
    let _config = Config::opened("rev-rename", &[&svn.wc]);
    let (detail, cx) = opened(&svn, cx);
    click("svn:2", cx);
    settle(cx);
    assert_eq!(files(&detail, cx), Some(vec!["Code/Z.cs".to_string()]));
    let text = detail.read_with(cx, |d, cx| d.pane_text(cx));
    assert!(text.contains("原来是 Code/A.cs"), "{text}");
    assert!(text.contains("内容没变"), "{text}");
}
