#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 按组提交 PR2：预检里的 L1（语法）、L2（名字依赖）与提交前核对警告（计划
//! `2026-12-20-svn-group-commit-pr2.md` Task 2、4、5；spec 验收用例 17、18）。
//!
//! fixture 同 `svn_group_commit.rs`（wc1 是「你」，白名单 `Code/`），扩展名多纳入 `.lua`。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_follow::fault;
use app_lib::engine::svn_follow::{follow, FollowOutcome};
use app_lib::engine::svn_group_commit::{
    preview_group_commit, run_group_commit, Blocker, GroupCommitExpect, GroupCommitOutcome,
    GroupCommitPreview,
};
use app_lib::engine::svn_group_names::{check_names_with_budget, NamesInput, GREP_CMDLINE_BUDGET};
use app_lib::engine::svn_journal;
use app_lib::engine::tsvn_hooks::HookHealth;
use std::collections::BTreeSet;
use svn_fixtures::{hybrid_with_colleague_exts, luajit_on_path, svn_cmd, SvnFixture};

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args).unwrap().trim().to_string()
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    let p = fx.wc().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}
fn commit_all(fx: &SvnFixture, msg: &str) -> String {
    git(fx, &["add", "-A"]);
    git(fx, &["commit", "-qm", msg]);
    git(fx, &["rev-parse", "HEAD"])
}

/// 把 `files` 放进 SVN 并跟进，作为基线。
fn seeded(files: &[(&str, &str)]) -> SvnFixture {
    let fx = hybrid_with_colleague_exts(&[".cs", ".lua"]);
    let mut paths = Vec::new();
    for (p, s) in files {
        write(&fx, p, s);
        paths.push(p.to_string());
    }
    let mut add = vec!["add", "--parents", "--force", "--non-interactive", "--"];
    add.extend(paths.iter().map(String::as_str));
    // 已受控的（`Code/A.cs`）add 会报 warning、退出 1，用 --force 让它照常
    let _ = std::process::Command::new("svn")
        .current_dir(fx.wc())
        .args(&add)
        .output()
        .unwrap();
    svn_cmd(&fx.wc(), &["commit", "-m", "seed", "--non-interactive"]);
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
    match follow(&fx.wc_str(), "seed").unwrap() {
        FollowOutcome::Done { .. } => {}
        other => panic!("seed 跟进应当 Done：{other:?}"),
    }
    fx
}

fn preview(fx: &SvnFixture, sel: &[&str]) -> GroupCommitPreview {
    let sel: Vec<String> = sel.iter().map(|s| s.to_string()).collect();
    preview_group_commit(&fx.wc_str(), &sel).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}

fn expect(p: &GroupCommitPreview, sel: &[&str], acknowledged: Vec<String>) -> GroupCommitExpect {
    GroupCommitExpect {
        commits: sel.iter().map(|s| s.to_string()).collect(),
        head: p.head.clone(),
        baseline_oid: p.baseline_oid.clone(),
        target_tree: p.target_tree.clone().unwrap(),
        files: p.files.iter().map(|f| f.path.clone()).collect(),
        message: "featureA".into(),
        acknowledged,
    }
}

fn svn_head_rev(fx: &SvnFixture) -> String {
    let out = std::process::Command::new("svn")
        .current_dir(fx.wc())
        .args([
            "info",
            "--show-item",
            "revision",
            "-r",
            "HEAD",
            "--non-interactive",
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 只读的证据：磁盘、分支、journal、服务器都没变。
struct Snapshot {
    status: String,
    head: String,
    rev: String,
}
fn snapshot(fx: &SvnFixture) -> Snapshot {
    Snapshot {
        status: git(fx, &["status", "--porcelain", "--untracked-files=all"]),
        head: git(fx, &["rev-parse", "HEAD"]),
        rev: svn_head_rev(fx),
    }
}
fn assert_untouched(fx: &SvnFixture, before: &Snapshot) {
    let now = snapshot(fx);
    assert_eq!(now.status, before.status);
    assert_eq!(now.head, before.head);
    assert_eq!(now.rev, before.rev);
    assert!(svn_journal::read(&fx.wc_str()).unwrap().is_none());
}

// —— L1（spec 用例 17）——

const MAIN_BASE: &str = "local M = {}\n\nfunction M.old()\n  return 1\nend\n\nreturn M\n";

/// featureA 加了 `function M.a()` 却没写完（缺 `end`），之后 featureB 在里面补了一行和那个 `end`。
/// 拆开后只含 featureA 的 `main.lua` 少一个 `end`；HEAD 与基线都能解析。
fn split_breaks_lua() -> (SvnFixture, String, String) {
    let fx = seeded(&[("Code/main.lua", MAIN_BASE)]);
    write(
        &fx,
        "Code/main.lua",
        "local M = {}\n\nfunction M.old()\n  return 1\nend\n\nfunction M.a()\n  if x then\n    y()\n  end\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] a");
    write(
        &fx,
        "Code/main.lua",
        "local M = {}\n\nfunction M.old()\n  return 1\nend\n\nfunction M.a()\n  if x then\n    y()\n  end\n  z()\nend\n\nreturn M\n",
    );
    let cb = commit_all(&fx, "[featureB] b");
    (fx, ca, cb)
}

#[test]
fn a_split_that_breaks_lua_is_blocked_at_the_function_line() {
    let (fx, ca, _) = split_breaks_lua();
    let before = snapshot(&fx);
    let p = preview(&fx, &[&ca]);
    let issues = p
        .blockers
        .iter()
        .find_map(|b| match b {
            Blocker::SyntaxError { issues } => Some(issues.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("应当有语法阻断：{:?}", p.blockers));
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].path, "Code/main.lua");
    assert_eq!(issues[0].line, 7);
    assert_eq!(issues[0].message, "第 7 行的 function 没有对应的 end");
    assert_eq!(issues[0].source, "treeSitter");
    assert_eq!(p.syntax_tool, "treeSitter");
    // T 仍给出、文件仍列出：用户看得到是哪些文件
    assert!(p.target_tree.is_some());
    assert_eq!(p.files.len(), 1);
    // L1 有错时不查名字，并说明
    assert!(p.warnings.is_empty() && p.hints.is_empty());
    assert!(
        p.unchecked.iter().any(|u| u.layer == "names"),
        "{:?}",
        p.unchecked
    );
    assert_untouched(&fx, &before);
}

#[test]
fn the_whole_group_parses_fine() {
    let (fx, ca, cb) = split_breaks_lua();
    let p = preview(&fx, &[&ca, &cb]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    assert_eq!(p.syntax_checked, 1);
    assert_eq!(p.syntax_tool, "treeSitter");
}

#[test]
fn a_file_already_broken_at_head_is_not_blocked() {
    let fx = seeded(&[("Code/main.lua", MAIN_BASE)]);
    let broken = "local M = {}\n\nfunction M.a()\n\nreturn M\n";
    write(&fx, "Code/main.lua", broken);
    let ca = commit_all(&fx, "[featureA] a");
    write(&fx, "Code/other.lua", "return 1\n");
    commit_all(&fx, "[featureB] b");
    let p = preview(&fx, &[&ca]);
    assert!(
        !p.blockers
            .iter()
            .any(|b| matches!(b, Blocker::SyntaxError { .. })),
        "{:?}",
        p.blockers
    );
}

#[test]
fn a_split_that_breaks_csharp_reports_a_line_range() {
    let base = "namespace N\n{\n    class A\n    {\n        void Old() { }\n    }\n}\n";
    let fx = seeded(&[("Code/A.cs", base)]);
    write(
        &fx,
        "Code/A.cs",
        "namespace N\n{\n    class A\n    {\n        void Old() { }\n        void M()\n        {\n            if (x) {\n                y();\n        }\n    }\n}\n",
    );
    let ca = commit_all(&fx, "[featureA] a");
    write(
        &fx,
        "Code/A.cs",
        "namespace N\n{\n    class A\n    {\n        void Old() { }\n        void M()\n        {\n            if (x) {\n                y();\n            }\n        }\n    }\n}\n",
    );
    commit_all(&fx, "[featureB] b");
    let p = preview(&fx, &[&ca]);
    let issues = p
        .blockers
        .iter()
        .find_map(|b| match b {
            Blocker::SyntaxError { issues } => Some(issues.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("应当有语法阻断：{:?}", p.blockers));
    assert_eq!(issues[0].path, "Code/A.cs");
    assert!(issues[0].end_line > issues[0].line, "{:?}", issues[0]);
    assert!(
        issues[0].message.contains("之间括号或块不配对"),
        "{:?}",
        issues[0]
    );
}

#[test]
fn luajit_is_the_judge_when_configured() {
    let Some(lj) = luajit_on_path() else {
        return; // 没装 LuaJIT 的机器跳过（svn_group_luajit.rs 里有不依赖它的用例）
    };
    let (fx, ca, _) = split_breaks_lua();
    app_lib::engine::svn_config::set_luajit(&fx.wc_str(), &lj).unwrap();
    let p = preview(&fx, &[&ca]);
    assert_eq!(p.syntax_tool, "luajit");
    assert_eq!(p.luajit.as_deref(), Some(lj.as_str()));
    let issues = p
        .blockers
        .iter()
        .find_map(|b| match b {
            Blocker::SyntaxError { issues } => Some(issues.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(issues[0].source, "luajit");
    assert_eq!(issues[0].line, 7);
}

// —— L2（spec 用例 18）——

const UTIL_BASE: &str = "local Util = {}\n\nreturn Util\n";
const MAIN_USES_UTIL: &str = "local Util = require(\"Util\")\nlocal M = {}\n\nreturn M\n";
const C_BASE: &str = "local C = {}\n\nfunction C:Show()\nend\n\nreturn C\n";

fn names_fixture() -> SvnFixture {
    seeded(&[
        ("Code/Util.lua", UTIL_BASE),
        ("Code/main.lua", MAIN_USES_UTIL),
        ("Code/C.lua", C_BASE),
    ])
}

/// featureB 在 `Util.lua` 定义 `Util.NewFromB`，之后 featureA 在 `main.lua` 调它。
fn uses_a_name_from_b() -> (SvnFixture, String, String) {
    let fx = names_fixture();
    write(
        &fx,
        "Code/Util.lua",
        "local Util = {}\n\nfunction Util.NewFromB()\n  return 1\nend\n\nreturn Util\n",
    );
    let cb = commit_all(&fx, "[featureB] util");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\n\nfunction M.go()\n  return Util.NewFromB()\nend\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] use it");
    (fx, ca, cb)
}

#[test]
fn using_a_name_only_another_group_defines_is_a_warning() {
    let (fx, ca, cb) = uses_a_name_from_b();
    let before = snapshot(&fx);
    let p = preview(&fx, &[&ca]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    assert!(p.hints.is_empty(), "{:?}", p.hints);
    assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
    let w = &p.warnings[0];
    assert_eq!(w.name, "NewFromB");
    assert_eq!(w.qualified, "Util.NewFromB");
    assert_eq!(w.used_in, "Code/main.lua");
    assert_eq!(w.used_line, 5);
    assert_eq!(w.defined_in, "Code/Util.lua");
    assert_eq!(w.elsewhere, 0);
    let by = w.defined_by.as_ref().unwrap();
    assert_eq!(by.oid, cb);
    assert_eq!(by.summary, "[featureB] util");
    assert_untouched(&fx, &before);
}

#[test]
fn a_common_name_with_other_definitions_is_only_a_hint() {
    let fx = names_fixture();
    write(
        &fx,
        "Code/B.lua",
        "local B = {}\n\nfunction B:Show()\nend\n\nreturn B\n",
    );
    commit_all(&fx, "[featureB] b view");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\n\nfunction M:open()\n  self.view:Show()\nend\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] open");
    let p = preview(&fx, &[&ca]);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    let h: Vec<&str> = p.hints.iter().map(|h| h.name.as_str()).collect();
    assert!(h.contains(&"Show"), "{:?}", p.hints);
    let show = p.hints.iter().find(|h| h.name == "Show").unwrap();
    assert!(show.elsewhere >= 1);
    assert!(show.defined_by.is_none());
}

#[test]
fn the_users_grep_config_does_not_turn_hints_into_warnings() {
    // grep.lineNumber / grep.column / color.grep 会改 `git grep -z -o` 的输出形状（独立 review 第 1 条）
    let fx = names_fixture();
    for (k, v) in [
        ("grep.lineNumber", "true"),
        ("grep.column", "true"),
        ("color.grep", "always"),
    ] {
        git(&fx, &["config", k, v]);
    }
    write(
        &fx,
        "Code/B.lua",
        "local B = {}\n\nfunction B:Show()\nend\n\nreturn B\n",
    );
    commit_all(&fx, "[featureB] b view");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\n\nfunction M:open()\n  self.view:Show()\nend\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] open");
    let p = preview(&fx, &[&ca]);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    assert!(p.hints.iter().any(|h| h.name == "Show"), "{:?}", p.hints);
}

#[test]
fn a_binary_lua_file_does_not_switch_the_check_off() {
    // 二进制文件匹配时 git grep 打 `Binary file … matches`（独立 review 第 3 条）
    let fx = seeded(&[
        ("Code/Util.lua", UTIL_BASE),
        ("Code/main.lua", MAIN_USES_UTIL),
        ("Code/C.lua", C_BASE),
        ("Code/blob.lua", "\u{0}\u{1}NewFromB\u{0}\n"),
    ]);
    write(
        &fx,
        "Code/Util.lua",
        "local Util = {}\n\nfunction Util.NewFromB()\n  return 1\nend\n\nreturn Util\n",
    );
    commit_all(&fx, "[featureB] util");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\nUtil.NewFromB()\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] use it");
    let p = preview(&fx, &[&ca]);
    assert!(p.unchecked.is_empty(), "{:?}", p.unchecked);
    assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
}

#[test]
fn a_failing_whitelist_lookup_is_unchecked_not_an_error() {
    let (fx, ca, _) = uses_a_name_from_b();
    let p = preview(&fx, &[&ca]);
    let baseline = git(&fx, &["rev-parse", "svn/base"]);
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let tree = p.target_tree.clone().unwrap();
    let files: Vec<String> = p.files.iter().map(|f| f.path.clone()).collect();
    let selected = vec![ca.clone()];
    let broken = |_: &[String]| -> app_lib::error::Result<BTreeSet<String>> {
        Err(app_lib::error::GitError::new("x", "boom"))
    };
    let input = NamesInput {
        baseline: &baseline,
        head: &head,
        target_tree: &tree,
        files: &files,
        selected: &selected,
        inside: &broken,
    };
    let r = check_names_with_budget(&fx.wc_str(), &input, GREP_CMDLINE_BUDGET).unwrap();
    assert!(r.warnings.is_empty());
    assert_eq!(r.unchecked.len(), 1);
    assert!(r.unchecked[0].reason.contains("boom"), "{:?}", r.unchecked);
}

#[test]
fn the_other_direction_reports_nothing() {
    // featureA 定义、featureB 用：提交 featureA 时不报（只查「S 依赖 U」）
    let fx = names_fixture();
    write(
        &fx,
        "Code/Util.lua",
        "local Util = {}\n\nfunction Util.FromA()\nend\n\nreturn Util\n",
    );
    let ca = commit_all(&fx, "[featureA] def");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\nUtil.FromA()\n\nreturn M\n",
    );
    commit_all(&fx, "[featureB] use");
    let p = preview(&fx, &[&ca]);
    assert!(
        p.warnings.is_empty() && p.hints.is_empty(),
        "{:?} {:?}",
        p.warnings,
        p.hints
    );
}

#[test]
fn defining_and_using_in_the_same_group_reports_nothing() {
    let fx = names_fixture();
    write(
        &fx,
        "Code/C.lua",
        "local C = {}\n\nfunction C:Show()\nend\n\nfunction C.Own()\nend\n\nreturn C\n",
    );
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\nC.Own()\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] both");
    write(&fx, "Code/other.lua", "return 2\n");
    commit_all(&fx, "[featureB] unrelated");
    let p = preview(&fx, &[&ca]);
    assert!(
        p.warnings.is_empty() && p.hints.is_empty(),
        "{:?} {:?}",
        p.warnings,
        p.hints
    );
}

#[test]
fn a_name_the_group_defines_itself_is_only_a_hint_when_another_group_adds_the_same_name() {
    // 两组各加一个面板，方法同名：featureA 调的是自己的 `Refresh`，不能说它「在 featureB 里定义」
    let fx = names_fixture();
    write(
        &fx,
        "Code/PanelA.lua",
        "local A = {}\n\nfunction A:Refresh()\nend\n\nfunction A:Open()\n  self:Refresh()\nend\n\nreturn A\n",
    );
    let ca = commit_all(&fx, "[featureA] panel a");
    write(
        &fx,
        "Code/PanelB.lua",
        "local B = {}\n\nfunction B:Refresh()\nend\n\nreturn B\n",
    );
    commit_all(&fx, "[featureB] panel b");
    let p = preview(&fx, &[&ca]);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    let h = p.hints.iter().find(|h| h.name == "Refresh").unwrap();
    assert!(h.elsewhere >= 1, "{h:?}");
}

#[test]
fn a_local_alias_of_the_other_groups_name_is_still_a_warning() {
    // `local NewFromB = Util.NewFromB` 也是一处「定义」，但值就取自别的组：仍是真依赖
    let fx = names_fixture();
    write(
        &fx,
        "Code/Util.lua",
        "local Util = {}\n\nfunction Util.NewFromB()\n  return 1\nend\n\nreturn Util\n",
    );
    commit_all(&fx, "[featureB] util");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal NewFromB = Util.NewFromB\nlocal M = { NewFromB = Util.NewFromB }\nNewFromB()\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] alias");
    let p = preview(&fx, &[&ca]);
    assert_eq!(p.warnings.len(), 1, "{:?} {:?}", p.warnings, p.hints);
    assert_eq!(p.warnings[0].name, "NewFromB");
}

/// 自己的定义用的正是别的组的同名东西（类型、`=>` 转发、转发函数）：是真依赖，不能当成「自己有」降成提示。
#[test]
fn an_own_definition_built_on_the_other_groups_name_is_still_a_warning() {
    let util_lua = "local Util = {}\n\nfunction Util.NewFromB()\n  return 1\nend\n\nreturn Util\n";
    let util_cs = "class Util\n{\n    public static int Total;\n}\n";
    for (name, theirs, mine) in [
        (
            "Data",
            ("Code/Data.cs", "class Data { }\n"),
            ("Code/Holder.cs", "class Holder\n{\n    public Data Data { get; set; }\n}\n"),
        ),
        (
            "Data",
            ("Code/Data.cs", "class Data { }\n"),
            ("Code/Maker.cs", "class Maker\n{\n    public Data Data() { return null; }\n}\n"),
        ),
        (
            "Total",
            ("Code/Util.cs", util_cs),
            ("Code/Sum.cs", "class Sum\n{\n    public int Total => Util.Total;\n}\n"),
        ),
        (
            "NewFromB",
            ("Code/Util.lua", util_lua),
            ("Code/main.lua", "local Util = require(\"Util\")\nlocal M = {}\n\nfunction M.NewFromB()\n  return Util.NewFromB()\nend\n\nreturn M\n"),
        ),
        (
            "NewFromB",
            ("Code/Util.lua", util_lua),
            ("Code/main.lua", "local Util = require(\"Util\")\nlocal M = {}\nM.NewFromB = function()\n  return Util.NewFromB()\nend\n\nreturn M\n"),
        ),
    ] {
        let fx = names_fixture();
        write(&fx, theirs.0, theirs.1);
        commit_all(&fx, "[featureB] theirs");
        write(&fx, mine.0, mine.1);
        let ca = commit_all(&fx, "[featureA] mine");
        let p = preview(&fx, &[&ca]);
        assert!(
            p.warnings.iter().any(|w| w.name == name),
            "{}: 警告 {:?}，提示 {:?}",
            mine.1,
            p.warnings,
            p.hints
        );
    }
}

/// 两组各加一个类，方法同名、互不相干：C# 也只出提示。
#[test]
fn unrelated_csharp_methods_with_the_same_name_are_only_a_hint() {
    let fx = names_fixture();
    write(
        &fx,
        "Code/PanelA.cs",
        "class PanelA\n{\n    public PanelA() { Refresh(); }\n    void Refresh() { }\n}\n",
    );
    let ca = commit_all(&fx, "[featureA] panel a");
    write(
        &fx,
        "Code/PanelB.cs",
        "class PanelB\n{\n    void Refresh() { }\n}\n",
    );
    commit_all(&fx, "[featureB] panel b");
    let p = preview(&fx, &[&ca]);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    assert!(p.hints.iter().any(|h| h.name == "Refresh"), "{:?}", p.hints);
}

#[test]
fn the_defining_commit_is_named_not_a_later_one_that_only_calls_it() {
    let fx = names_fixture();
    let def = "local Util = {}\n\nfunction Util.NewFromB()\n  return 1\nend\n";
    write(&fx, "Code/Util.lua", &format!("{def}\nreturn Util\n"));
    let cb = commit_all(&fx, "[featureB] util");
    write(
        &fx,
        "Code/Util.lua",
        &format!("{def}\nUtil.NewFromB()\n\nreturn Util\n"),
    );
    commit_all(&fx, "[featureC] only calls it");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\nUtil.NewFromB()\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] use it");
    let p = preview(&fx, &[&ca]);
    assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
    assert_eq!(p.warnings[0].defined_by.as_ref().unwrap().oid, cb);
}

#[test]
fn a_name_from_a_local_only_commit_is_a_warning_too() {
    let fx = names_fixture();
    write(
        &fx,
        "Code/Util.lua",
        "local Util = {}\n\nfunction Util.DebugOnly()\nend\n\nreturn Util\n",
    );
    git(&fx, &["add", "-A"]);
    git(
        &fx,
        &["commit", "-qm", "[featureB] 调试\n\nLocal-Only: true"],
    );
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\nUtil.DebugOnly()\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] use");
    let p = preview(&fx, &[&ca]);
    assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
    assert_eq!(p.warnings[0].name, "DebugOnly");
}

#[test]
fn many_candidates_are_grepped_in_batches_with_the_same_result() {
    // 一半名字在基线的 C.lua 里已经出现过（注释里）：分批之后「别处」的计数也要一样
    let extra: String = (0..150).map(|i| format!("-- FromB{i:03}\n")).collect();
    let fx = seeded(&[
        ("Code/Util.lua", UTIL_BASE),
        ("Code/main.lua", MAIN_USES_UTIL),
        ("Code/C.lua", &format!("{C_BASE}{extra}")),
    ]);
    let defs: String = (0..300)
        .map(|i| format!("function Util.FromB{i:03}()\nend\n"))
        .collect();
    write(
        &fx,
        "Code/Util.lua",
        &format!("local Util = {{}}\n{defs}\nreturn Util\n"),
    );
    commit_all(&fx, "[featureB] many");
    let calls: String = (0..300).map(|i| format!("Util.FromB{i:03}()\n")).collect();
    write(
        &fx,
        "Code/main.lua",
        &format!("local Util = require(\"Util\")\nlocal M = {{}}\n{calls}\nreturn M\n"),
    );
    let ca = commit_all(&fx, "[featureA] use many");
    let repo = fx.wc_str();
    let p = preview(&fx, &[&ca]);
    assert!(p.blockers.is_empty(), "{:?}", p.blockers);
    let baseline = git(&fx, &["rev-parse", "svn/base"]);
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let tree = p.target_tree.clone().unwrap();
    let files: Vec<String> = p.files.iter().map(|f| f.path.clone()).collect();
    let selected = vec![ca.clone()];
    let all = |ps: &[String]| Ok(ps.iter().cloned().collect::<BTreeSet<String>>());
    let input = NamesInput {
        baseline: &baseline,
        head: &head,
        target_tree: &tree,
        files: &files,
        selected: &selected,
        inside: &all,
    };
    let small = check_names_with_budget(&repo, &input, 200).unwrap();
    let big = check_names_with_budget(&repo, &input, GREP_CMDLINE_BUDGET).unwrap();
    assert_eq!(small, big);
    assert_eq!(big.warnings.len(), 150);
    assert_eq!(big.hints.len(), 150);
    assert_eq!(p.warnings.len(), 150);
}

#[test]
fn files_outside_the_whitelist_do_not_count_as_elsewhere() {
    // `Tools/` 不在白名单：那里的同名不算「别处有」，仍是警告
    let (fx, ca, _) = uses_a_name_from_b();
    write(&fx, "Tools/x.lua", "NewFromB()\n");
    git(&fx, &["add", "-f", "Tools/x.lua"]);
    git(&fx, &["commit", "-qm", "[featureC] tool"]);
    let p = preview(&fx, &[&ca]);
    assert_eq!(
        p.warnings.len(),
        1,
        "warnings {:?} hints {:?}",
        p.warnings,
        p.hints
    );
}

// —— 提交前核对警告（Task 5）——

#[test]
fn a_warning_must_be_acknowledged_before_committing() {
    let (fx, ca, _) = uses_a_name_from_b();
    let p = preview(&fx, &[&ca]);
    assert_eq!(p.warnings.len(), 1);
    let before = snapshot(&fx);
    let e = run_group_commit(&fx.wc_str(), &expect(&p, &[&ca], Vec::new())).unwrap_err();
    assert_eq!(e.code, "svn_group_needs_reconfirm", "{}", e.message);
    assert_untouched(&fx, &before);
    // 多出不存在的键不影响；带上正确的键就提交
    let keys = vec!["Nope\0Code/x.lua".to_string(), p.warnings[0].key()];
    match run_group_commit(&fx.wc_str(), &expect(&p, &[&ca], keys)).unwrap() {
        GroupCommitOutcome::Committed { files, .. } => assert_eq!(files, vec!["Code/main.lua"]),
        other => panic!("应当提交了：{other:?}"),
    }
}

#[test]
fn hints_need_no_acknowledgement() {
    let fx = names_fixture();
    write(
        &fx,
        "Code/B.lua",
        "local B = {}\n\nfunction B:Show()\nend\n\nreturn B\n",
    );
    commit_all(&fx, "[featureB] b view");
    write(
        &fx,
        "Code/main.lua",
        "local Util = require(\"Util\")\nlocal M = {}\n\nfunction M:open()\n  self.view:Show()\nend\n\nreturn M\n",
    );
    let ca = commit_all(&fx, "[featureA] open");
    let p = preview(&fx, &[&ca]);
    assert!(p.warnings.is_empty());
    assert!(!p.hints.is_empty());
    match run_group_commit(&fx.wc_str(), &expect(&p, &[&ca], Vec::new())).unwrap() {
        GroupCommitOutcome::Committed { .. } => {}
        other => panic!("应当提交了：{other:?}"),
    }
}

#[test]
fn pr1_frontends_without_the_field_still_deserialize() {
    let v = serde_json::json!({
        "commits": ["a"], "head": "h", "baselineOid": "b", "targetTree": "t",
        "files": ["Code/A.cs"], "message": "m"
    });
    let e: GroupCommitExpect = serde_json::from_value(v).unwrap();
    assert!(e.acknowledged.is_empty());
}

#[test]
fn syntax_blocker_serializes_for_the_frontend() {
    let b = Blocker::SyntaxError {
        issues: vec![app_lib::engine::svn_group_syntax::SyntaxIssue {
            path: "Code/main.lua".into(),
            line: 2,
            end_line: 2,
            message: "第 2 行的 function 没有对应的 end".into(),
            source: "luajit".into(),
        }],
    };
    assert_eq!(
        serde_json::to_value(&b).unwrap(),
        serde_json::json!({ "kind": "syntaxError", "issues": [{
            "path": "Code/main.lua", "line": 2, "endLine": 2,
            "message": "第 2 行的 function 没有对应的 end", "source": "luajit"
        }]})
    );
}
