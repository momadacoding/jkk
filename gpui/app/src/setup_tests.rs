//! 初始化页：真的 SVN 工作副本、真的窗口。

use gpui_kit::{Entity, TestAppContext, VisualTestContext};

use super::{click, current, disk, window, Config, View};
use crate::setup::Setup;
use crate::shell::Shell;
use crate::test_repo::SvnRepo;
use crate::Load;

/// 像用户那样从「+」打开：没初始化的，下次启动不会自己还原。
fn open(shell: &Entity<Shell>, svn: &SvnRepo, cx: &mut VisualTestContext) -> View {
    let path = svn.wc.path().to_string();
    shell.update_in(cx, |s, window, cx| s.open_picked(path, window, cx));
    cx.run_until_parked();
    current(shell, cx)
}

fn page(view: &View, cx: &VisualTestContext) -> Entity<Setup> {
    view.read_with(cx, |v, _| match &v.load {
        Load::Setup(setup) => setup.clone(),
        _ => panic!("不在初始化页"),
    })
}

fn shown(view: &View, cx: &VisualTestContext) -> (usize, Option<String>, Vec<String>) {
    page(view, cx).read_with(cx, |s, _| s.shown())
}

fn fill(view: &View, dirs: &str, extensions: &str, cx: &mut VisualTestContext) {
    page(view, cx).update_in(cx, |s, window, cx| s.fill(dirs, extensions, window, cx));
    cx.run_until_parked();
}

fn has_git(svn: &SvnRepo) -> bool {
    svn.wc.0.join(".git").exists()
}

/// 从头走到尾：结果页等用户看完才换成提交图，磁盘上没提交的改动不动。
#[gpui_kit::test]
fn a_plain_working_copy_is_set_up_and_opened(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup");
    svn.wc.write("Code/A.cs", b"mine\n");
    let _config = Config::new("setup");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    // 目录还空着，点不动
    click("setup-check", cx);
    assert_eq!(shown(&view, cx).0, 0);
    fill(&view, "Code\n", "cs", cx);
    click("setup-check", cx);
    assert_eq!(shown(&view, cx), (1, None, Vec::new()));
    assert!(!has_git(&svn), "检查什么都不建");
    click("setup-build", cx);
    assert_eq!(shown(&view, cx), (2, None, Vec::new()));
    click("setup-open", cx);
    assert!(view.read_with(cx, |v, _| matches!(v.load, Load::Loaded(_))));
    assert_eq!(svn.wc.read_git(&["branch", "--show-current"]), "work");
    assert_eq!(disk(&svn, "Code/A.cs"), "mine\n");
    assert_eq!(svn.wc.read_git(&["status", "--porcelain"]), " M Code/A.cs");
}

/// 目录写错了：留在这一页，写的都还在，什么都没建。
#[gpui_kit::test]
fn a_wrong_directory_can_be_corrected(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-wrong");
    let _config = Config::new("setup-wrong");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    fill(&view, "Nope", "cs", cx);
    click("setup-check", cx);
    let (at, error, _) = shown(&view, cx);
    assert_eq!((at, error.as_deref()), (0, Some("setup_no_such_path")));
    assert!(!has_git(&svn));
    fill(&view, "Code", "cs", cx);
    click("setup-check", cx);
    assert_eq!(shown(&view, cx), (1, None, Vec::new()));
    // 回上一步改范围
    click("setup-back", cx);
    assert_eq!(shown(&view, cx).0, 0);
}

/// 检查之后又冒出一个会挡文件的 `.gitignore`：先摆出来，再点一次才建。
#[gpui_kit::test]
fn an_ignore_file_is_never_renamed_unseen(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-ignore");
    let _config = Config::new("setup-ignore");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    fill(&view, "Code", "cs", cx);
    click("setup-check", cx);
    svn.wc.write("Code/.gitignore", b"*.cs\n");
    click("setup-build", cx);
    let (at, error, conflicts) = shown(&view, cx);
    assert_eq!((at, conflicts), (1, vec!["Code/.gitignore".to_string()]));
    assert_eq!(error.as_deref(), Some("svn_gitignore_unconfirmed"));
    assert!(!has_git(&svn));
    assert_eq!(disk(&svn, "Code/.gitignore"), "*.cs\n");
    click("setup-build", cx);
    assert_eq!(shown(&view, cx).0, 2);
    assert_eq!(disk(&svn, "Code/.gitignore.jkk-disabled"), "*.cs\n");
}

/// 勾了「尊重」：`.gitignore` 不动，被挡的文件不收。
#[gpui_kit::test]
fn an_ignore_file_can_be_respected(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-respect");
    svn.wc.write("Code/B.cs", b"b\n");
    svn.svn(&["add", "-q", "Code/B.cs"]);
    svn.svn(&["commit", "-q", "-m", "b"]);
    svn.update();
    svn.wc.write("Code/.gitignore", b"B.cs\n");
    let _config = Config::new("setup-respect");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    fill(&view, "Code", "cs", cx);
    click("setup-check", cx);
    click("setup-respect", cx);
    click("setup-build", cx);
    assert_eq!(shown(&view, cx), (2, None, Vec::new()));
    assert_eq!(disk(&svn, "Code/.gitignore"), "B.cs\n");
    assert_eq!(svn.wc.read_git(&["ls-files"]), "Code/A.cs");
}

/// 开着初始化页时在别处建好了：不会一直失败，给「打开」。
#[gpui_kit::test]
fn a_copy_set_up_elsewhere_can_be_opened(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-elsewhere");
    let _config = Config::new("setup-elsewhere");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    fill(&view, "Code", "cs", cx);
    click("setup-check", cx);
    jkk_core::engine::svn_init::init_hybrid(&jkk_core::engine::svn_init::InitRequest {
        repo_root: svn.wc.path().to_string(),
        whitelist: vec!["Code/".into()],
        extensions: vec![".cs".into()],
    })
    .unwrap();
    click("setup-build", cx);
    click("setup-open", cx);
    assert!(view.read_with(cx, |v, _| matches!(v.load, Load::Loaded(_))));
}

/// 有 `.svn` 又有来历不明的 `.git`：不打开，也不提供初始化。
#[gpui_kit::test]
fn a_foreign_git_directory_is_left_alone(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-foreign");
    svn.wc.git(&["init", "-q"]);
    let _config = Config::new("setup-foreign");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    view.read_with(cx, |v, _| match &v.load {
        Load::Failed(why) => assert!(why.contains("没有 jkk 的配置"), "{why}"),
        _ => panic!("不该打开"),
    });
    assert!(has_git(&svn));
}

/// 建库途中不能关标签页：成没成没人告诉用户。
#[gpui_kit::test]
fn the_tab_stays_while_it_is_being_set_up(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-busy");
    let _config = Config::new("setup-busy");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    let tabs = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.tabs.list().len());
    page(&view, cx).update(cx, |s, _| s.pretend_busy(true));
    shell.update_in(cx, |s, window, cx| s.close(0, window, cx));
    assert_eq!(tabs(cx), 1);
    page(&view, cx).update(cx, |s, _| s.pretend_busy(false));
    shell.update_in(cx, |s, window, cx| s.close(0, window, cx));
    assert_eq!(tabs(cx), 0);
}

fn failed(view: &View, cx: &VisualTestContext) -> String {
    view.read_with(cx, |v, _| match &v.load {
        Load::Failed(why) => why.clone(),
        _ => panic!("不该打开"),
    })
}

/// 照提示移走 `.git`，再打开同一个文件夹：标签页还开着，也要重新看一遍。
#[gpui_kit::test]
fn moving_the_foreign_git_away_leads_to_setup(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-moved");
    svn.wc.git(&["init", "-q"]);
    let _config = Config::new("setup-moved");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    failed(&view, cx);
    std::fs::rename(svn.wc.0.join(".git"), svn.wc.0.join("old-git")).unwrap();
    open(&shell, &svn, cx);
    assert_eq!(shown(&view, cx).0, 0);
}

/// 建库建到一半被杀掉：配置在，提交一个都没有。
#[gpui_kit::test]
fn a_half_built_repository_is_explained(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("setup-half");
    let config = disk(&svn, ".git/mygitclient.json");
    std::fs::remove_dir_all(svn.wc.0.join(".git")).unwrap();
    svn.wc.git(&["init", "-q"]);
    svn.wc.write(".git/mygitclient.json", config.as_bytes());
    let _config = Config::new("setup-half");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    let why = failed(&view, cx);
    assert!(why.contains("没有做完"), "{why}");
}

/// 建库要几分钟，人去了别的标签页：没做成也要看得到。
#[gpui_kit::test]
fn a_failure_on_a_hidden_tab_is_reported(cx: &mut TestAppContext) {
    let (svn, other) = (SvnRepo::raw("setup-hidden"), SvnRepo::raw("setup-other"));
    let _config = Config::new("setup-hidden");
    let (shell, cx) = window(cx);
    open(&shell, &other, cx);
    let view = open(&shell, &svn, cx);
    fill(&view, "Code", "cs", cx);
    click("setup-check", cx);
    svn.wc.write("Code/.gitignore", b"*.cs\n");
    page(&view, cx).update(cx, |s, cx| s.build(cx));
    shell.update_in(cx, |s, window, cx| s.activate(0, window, cx));
    cx.run_until_parked();
    let note = shell.read_with(cx, |s, _| s.note.clone()).unwrap();
    assert!(note.contains("没有初始化好"), "{note}");
}

/// 正在建库时不退出，原因写在窗口里。
#[gpui_kit::test]
fn the_app_does_not_quit_while_building(cx: &mut TestAppContext) {
    let svn = SvnRepo::raw("setup-quit");
    let _config = Config::new("setup-quit");
    let (shell, cx) = window(cx);
    let view = open(&shell, &svn, cx);
    assert!(shell.update(cx, |s, cx| s.may_quit(cx)));
    page(&view, cx).update(cx, |s, _| s.pretend_busy(true));
    assert!(!shell.update(cx, |s, cx| s.may_quit(cx)));
    assert!(shell.read_with(cx, |s, _| s.note.is_some()));
}
