//! 纳入更多扩展名、TortoiseSVN 钩子、服务器核对。真的 SVN 仓库、真的窗口；钩子存在假的地方。

use std::time::Duration;

use gpui_kit::{TestAppContext, VisualTestContext};
use jkk_core::engine::svn_config::{read_config, BASELINE_BRANCH};
use jkk_core::engine::tsvn_hooks::parse_hooks;
use jkk_view::svn::hooks::Hooked;

use super::{
    auto_follow, banner, check, click, current, dialog_open, disk, notice, said, window, Config,
    View,
};
use crate::extend_dialog::load;
use crate::hooks_dialog::fake;
use crate::test_repo::SvnRepo;

fn extensions(svn: &SvnRepo) -> Vec<String> {
    read_config(svn.wc.path()).unwrap().extensions
}

fn open_extend(view: &View, cx: &mut VisualTestContext) {
    view.update_in(cx, |v, window, cx| v.ask_extensions(window, cx));
    cx.run_until_parked();
}

fn open_hooks(view: &View, cx: &mut VisualTestContext) {
    view.update_in(cx, |v, window, cx| v.ask_hooks(window, cx));
    cx.run_until_parked();
}

/// 过这么久，再核对一次。
fn later(view: &View, seconds: u64, cx: &mut VisualTestContext) {
    check(view, cx);
    cx.executor().advance_clock(Duration::from_secs(seconds));
    cx.run_until_parked();
}

/// 从填写到跟进：本地改过的 .md 纳入之后还是改过的样子，磁盘不动，分支跟到新基线。
#[gpui_kit::test]
fn more_extensions_are_previewed_then_taken_in(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("ext-ok");
    svn.mate_writes("Code/Read.md", "from svn\n");
    svn.update();
    // 基线跟到这一版
    let _config = Config::opened("ext-ok", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    svn.wc.write("Code/Read.md", b"mine\n");
    check(&view, cx);
    open_extend(&view, cx);
    assert!(dialog_open(cx));
    cx.simulate_input("md");
    // 第一下只是预览
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(dialog_open(cx));
    assert_eq!(extensions(&svn), [".cs"]);
    click("extend-ok", cx);
    assert!(!dialog_open(cx), "{:?}", notice(&view, cx));
    assert_eq!(extensions(&svn), [".cs", ".md"], "{:?}", notice(&view, cx));
    let all = said(&view, cx);
    assert!(all.iter().any(|s| s.contains("已纳入 .md")), "{all:?}");
    assert_eq!(disk(&svn, "Code/Read.md"), "mine\n");
    assert_eq!(svn.wc.read_git(&["show", "HEAD:Code/Read.md"]), "from svn");
    assert!(svn.wc.read_git(&["status", "--short"]).contains("Read.md"));
    let merged = svn.wc.read_git(&["merge-base", "HEAD", BASELINE_BRANCH]);
    assert_eq!(merged, svn.wc.read_git(&["rev-parse", BASELINE_BRANCH]));
}

/// 改了输入，之前的预览就不作数；有删掉的文件挡着时纳入不了。
#[gpui_kit::test]
fn what_is_taken_in_is_what_was_previewed(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("ext-blocked");
    svn.mate_writes("Code/Read.md", "from svn\n");
    svn.update();
    svn.svn(&["rm", "-q", "Code/Read.md"]);
    let _config = Config::opened("ext-blocked", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    open_extend(&view, cx);
    cx.simulate_input("txt");
    click("extend-preview", cx);
    // 又添了几个字：要重新预览
    cx.simulate_input("x");
    cx.run_until_parked();
    // 找不到这个按钮会直接失败：现在又是「预览」，不是「纳入」
    click("extend-preview", cx);
    for _ in 0..4 {
        cx.simulate_keystrokes("backspace");
    }
    cx.simulate_input("md");
    click("extend-preview", cx);
    // 挡着时按钮还是「预览」，照提示还原之后不用重开框
    svn.svn(&["revert", "-q", "Code/Read.md"]);
    click("extend-preview", cx);
    assert_eq!(extensions(&svn), [".cs"]);
    click("extend-ok", cx);
    assert_eq!(extensions(&svn), [".cs", ".md"], "{:?}", notice(&view, cx));
}

/// 纳入到一半被强行结束：清单换了、基线没换。核对状态时退回去，不用等人打开框。
#[gpui_kit::test]
fn an_interrupted_taking_in_is_settled_by_the_check(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("ext-killed");
    svn.mate_writes("Code/Read.md", "from svn\n");
    svn.update();
    let _config = Config::opened("ext-killed", &[&svn.wc]);
    let git = std::path::Path::new(svn.wc.path()).join(".git");
    let config = git.join("mygitclient.json");
    std::fs::copy(&config, git.join("mygitclient.json.jkk-append.bak")).unwrap();
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text.replace("\".cs\"", "\".cs\", \".md\"")).unwrap();
    assert_eq!(extensions(&svn), [".cs", ".md"]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    assert_eq!(extensions(&svn), [".cs"]);
    open_extend(&view, cx);
    assert!(dialog_open(cx), "{:?}", notice(&view, cx));
}

/// 备份读不出来，没法自动收拾：框照样打开，说得出原因，什么都不动。
#[gpui_kit::test]
fn an_unreadable_backup_is_explained_in_the_dialog(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("ext-bad-backup");
    svn.mate_writes("Code/Read.md", "from svn\n");
    svn.update();
    let _config = Config::opened("ext-bad-backup", &[&svn.wc]);
    let git = std::path::Path::new(svn.wc.path()).join(".git");
    let config = git.join("mygitclient.json");
    let backup = git.join("mygitclient.json.jkk-append.bak");
    std::fs::write(&backup, "half").unwrap();
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text.replace("\".cs\"", "\".cs\", \".md\"")).unwrap();
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    open_extend(&view, cx);
    assert!(dialog_open(cx), "{:?}", notice(&view, cx));
    let why = load(svn.wc.path()).unwrap_err().message;
    assert!(why.contains("备份"), "{why}");
    assert!(backup.exists());
}

/// 在 TortoiseSVN 里自己删掉了坏钩子：打开框看一眼，顶部那行也跟着没了。
#[gpui_kit::test]
fn hooks_removed_elsewhere_are_noticed(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("hooks-elsewhere");
    fake::put(Some(&broken(&svn)));
    let _config = Config::opened("hooks-elsewhere", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    later(&view, 4, cx);
    fake::put(None);
    click("svn-hooks", cx);
    let now = view.read_with(cx, |v, _| v.svn_state.hooks.clone());
    assert_eq!(now, Some(Hooked::No));
}

/// 读不出工作副本时也能撤销：TortoiseSVN 还在照着设置跑。
#[gpui_kit::test]
fn hooks_can_be_removed_without_a_working_copy(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("hooks-no-wc");
    fake::put(Some(&broken(&svn)));
    let _config = Config::opened("hooks-no-wc", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    let config = std::path::Path::new(svn.wc.path()).join(".git/mygitclient.json");
    std::fs::write(config, "not json").unwrap();
    open_hooks(&view, cx);
    click("hooks-remove", cx);
    click("confirm-ok", cx);
    let left = fake::read().unwrap().unwrap_or_default();
    assert!(parse_hooks(&left).is_empty(), "{left}");
}

/// 指向一个不在了的程序。
fn broken(svn: &SvnRepo) -> String {
    let wc = svn.wc.path().replace('/', "\\");
    let command = format!("\"D:\\gone\\app.exe\" --tsvn-hook post_commit --repo \"{wc}\"");
    format!("post_commit_hook\n{wc}\n{command}\ntrue\nhide\nask\n")
}

/// SVN 侧有新内容还没跟进：不让填，直接说先做什么。
#[gpui_kit::test]
fn taking_in_waits_until_the_baseline_is_followed(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("ext-behind");
    svn.mate_commits("theirs");
    svn.update();
    let _config = Config::opened("ext-behind", &[&svn.wc]);
    auto_follow(false);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    open_extend(&view, cx);
    assert!(!dialog_open(cx));
    assert!(notice(&view, cx).unwrap().contains("横幅"));
}

/// 注册写进去的是列出来的那几条，别人的原样留着；撤销先问，只删自己的。
#[gpui_kit::test]
fn hooks_are_registered_and_removed_without_touching_others(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("hooks");
    let other = "pre_connect_hook\nD:\\other\nD:\\tools\\vpn.exe\ntrue\nhide\nask\n";
    fake::put(Some(other));
    let _config = Config::opened("hooks", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    later(&view, 4, cx);
    let hooks = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.svn_state.hooks.clone());
    assert_eq!(hooks(cx), Some(Hooked::No));
    open_hooks(&view, cx);
    click("hooks-ok", cx);
    assert!(!dialog_open(cx));
    assert_eq!(hooks(cx), Some(Hooked::Here { block: true }));
    let value = fake::read().unwrap().unwrap();
    assert!(value.contains(other.trim_end()));
    assert!(parse_hooks(&value).len() > 1);
    open_hooks(&view, cx);
    click("hooks-remove", cx);
    // 还没确认
    assert_eq!(fake::read().unwrap().as_deref(), Some(value.as_str()));
    click("confirm-ok", cx);
    assert!(!dialog_open(cx));
    assert_eq!(hooks(cx), Some(Hooked::No));
    assert_eq!(
        parse_hooks(&fake::read().unwrap().unwrap()),
        parse_hooks(other)
    );
}

/// 钩子指向的程序没了，TortoiseSVN 会报错：顶部提醒，点进去能修。
#[gpui_kit::test]
fn broken_hooks_are_pointed_out(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("hooks-broken");
    fake::put(Some(&broken(&svn)));
    let _config = Config::opened("hooks-broken", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    later(&view, 4, cx);
    click("svn-hooks", cx);
    click("hooks-ok", cx);
    let now = view.read_with(cx, |v, _| v.svn_state.hooks.clone());
    assert_eq!(now, Some(Hooked::Here { block: true }));
    let warned = now.and_then(|h| h.warning());
    assert_eq!(warned, None);
}

/// 目录被排除掉：SVN 自己的检查全都正常，只有问服务器才知道。断网时不打扰，提醒也不丢。
#[gpui_kit::test]
fn files_only_on_the_server_are_reported(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("audit");
    svn.mate_writes("Code/Deep/D.cs", "deep\n");
    svn.update();
    let _config = Config::opened("audit", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    later(&view, 4, cx);
    let row = |cx: &VisualTestContext| {
        view.read_with(cx, |v, _| v.audit_row().map(|s| s.sheet.unwrap().plain()))
    };
    assert_eq!(row(cx), None);
    svn.svn(&["update", "-q", "--set-depth=exclude", "Code/Deep"]);
    later(&view, 61, cx);
    later(&view, 61, cx);
    assert!(row(cx).unwrap().contains("Code/Deep/D.cs"));
    // 同一件事不再说成「有新内容」
    assert_eq!(banner(&view, cx), None);
    svn.unplug();
    svn.wc.write("Code/A.cs", b"again\n");
    later(&view, 400, cx);
    assert!(row(cx).is_some());
    assert_eq!(banner(&view, cx), None);
}

/// 另外还有同事的新内容：两条都在，但不给会被拒绝的「跟进」。文件更新回来就恢复。
#[gpui_kit::test]
fn following_waits_for_the_missing_files(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("audit-part");
    svn.mate_writes("Code/Deep/D.cs", "deep\n");
    svn.update();
    let _config = Config::opened("audit-part", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    // 先让基线记下它
    check(&view, cx);
    auto_follow(false);
    svn.svn(&["update", "-q", "--set-depth=exclude", "Code/Deep"]);
    svn.mate_commits("theirs");
    svn.update();
    later(&view, 4, cx);
    later(&view, 61, cx);
    let shown = |cx: &VisualTestContext| view.read_with(cx, |v, _| v.svn_banner()).unwrap();
    assert!(shown(cx).todo.contains("更新回来"), "{:?}", shown(cx));
    assert!(shown(cx).actions.is_empty());
    svn.svn(&["update", "-q", "--set-depth=infinity", "Code/Deep"]);
    check(&view, cx);
    assert!(!shown(cx).actions.is_empty());
}

/// 同事删掉了被排除目录里的文件：本地那份清单看着像缺了，其实跟进就好，按钮要在。
#[gpui_kit::test]
fn a_file_deleted_by_a_colleague_can_still_be_followed(cx: &mut TestAppContext) {
    let svn = SvnRepo::new("audit-gone");
    svn.mate_writes("Code/Deep/D.cs", "deep\n");
    svn.update();
    let _config = Config::opened("audit-gone", &[&svn.wc]);
    let (shell, cx) = window(cx);
    let view = current(&shell, cx);
    check(&view, cx);
    auto_follow(false);
    svn.svn(&["update", "-q", "--set-depth=exclude", "Code/Deep"]);
    svn.svn(&["rm", "-q", "-m", "gone", "^/Code/Deep/D.cs"]);
    later(&view, 4, cx);
    later(&view, 61, cx);
    assert!(view.read_with(cx, |v, _| v.audit_row().is_none()));
    assert!(banner(&view, cx).unwrap().contains("新内容"));
    click("svn-follow", cx);
    assert_eq!(banner(&view, cx), None, "{:?}", notice(&view, cx));
    let listed = svn
        .wc
        .read_git(&["ls-tree", "-r", "--name-only", BASELINE_BRANCH]);
    assert!(!listed.contains("D.cs"), "{listed}");
}
