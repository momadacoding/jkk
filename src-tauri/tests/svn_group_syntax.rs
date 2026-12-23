#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 按组提交 L1（计划 `2026-12-20-svn-group-commit-pr2.md` Task 2）：纯函数部分，内存里的内容。
//! 用 fixture 走预检的用例（spec 用例 17）在 `svn_group_commit.rs`。

use app_lib::engine::svn_group_parse::{Lang, MAX_PARSE_BYTES};
use app_lib::engine::svn_group_syntax::{check_contents, tree_sitter_issues, SyntaxTool};
use std::cell::Cell;

const MISSING_END: &[u8] =
    b"local M = {}\nfunction M.a()\n  if x then\n    y()\n  end\n\nfunction M.b()\nend\nreturn M\n";
const GOOD_LUA: &[u8] = b"local M = {}\nfunction M.a()\nend\nreturn M\n";

fn messages(lang: Lang, src: &[u8]) -> Vec<(u32, u32, String)> {
    tree_sitter_issues(lang, "x", src)
        .unwrap()
        .into_iter()
        .map(|i| (i.line, i.end_line, i.message))
        .collect()
}

#[test]
fn missing_end_names_the_unclosed_block_line() {
    assert_eq!(
        messages(Lang::Lua, MISSING_END),
        vec![(2, 2, "第 2 行的 function 没有对应的 end".into())]
    );
    // 块在文件末尾没闭合时 tree-sitter 给的不是 MISSING，是一个大范围的 ERROR
    assert_eq!(
        messages(Lang::Lua, b"if a then\n  b()\n"),
        vec![(1, 2, "第 1–2 行之间括号或块不配对".into())]
    );
}

#[test]
fn single_line_error_and_wide_error_have_their_own_wording() {
    assert_eq!(
        messages(Lang::Lua, b"local x = = 1\n"),
        vec![(1, 1, "第 1 行有解析不了的写法".into())]
    );
    assert_eq!(
        messages(Lang::Lua, b"while true do\n  x()\n\nfor i=1,2 do\nend\n"),
        vec![(1, 5, "第 1–5 行之间括号或块不配对".into())]
    );
    let cs = b"namespace N\n{\n    class A\n    {\n        void M()\n        {\n            if (x) {\n                y();\n        }\n    }\n}\n";
    assert_eq!(
        messages(Lang::CSharp, cs),
        vec![(1, 11, "第 1–11 行之间括号或块不配对".into())]
    );
    assert_eq!(
        messages(
            Lang::CSharp,
            b"class A {\n  void M() {\n    int x = ;\n  }\n}\n"
        ),
        vec![(3, 3, "第 3 行有解析不了的写法".into())]
    );
}

#[test]
fn at_most_three_issues_per_file() {
    let src = b"local a = = 1\nlocal b = = 1\nlocal c = = 1\nlocal d = = 1\nlocal e = = 1\n";
    assert_eq!(messages(Lang::Lua, src).len(), 3);
}

fn files(v: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
    v.iter().map(|(p, b)| (p.to_string(), b.to_vec())).collect()
}

#[test]
fn reported_only_when_target_breaks_and_head_and_base_do_not() {
    let f = files(&[("main.lua", MISSING_END)]);
    // T 坏、HEAD 好、BASE 好 → 报
    let r = check_contents(
        &f,
        |_| Ok([Some(GOOD_LUA.to_vec()), Some(GOOD_LUA.to_vec())]),
        None,
    )
    .unwrap();
    assert_eq!(r.issues.len(), 1);
    assert_eq!(r.issues[0].path, "main.lua");
    assert_eq!(r.issues[0].source, "treeSitter");
    assert_eq!(r.tool, SyntaxTool::TreeSitter);
    assert_eq!(r.checked, 1);
    // T 坏、HEAD 也坏 → 不报
    let r = check_contents(
        &f,
        |_| Ok([Some(MISSING_END.to_vec()), Some(GOOD_LUA.to_vec())]),
        None,
    )
    .unwrap();
    assert!(r.issues.is_empty());
    // T 坏、HEAD 好、BASE 坏 → 不报
    let r = check_contents(
        &f,
        |_| Ok([Some(GOOD_LUA.to_vec()), Some(MISSING_END.to_vec())]),
        None,
    )
    .unwrap();
    assert!(r.issues.is_empty());
    // 新增文件（BASE 没有）、T 坏、HEAD 好 → 报
    let r = check_contents(&f, |_| Ok([Some(GOOD_LUA.to_vec()), None]), None).unwrap();
    assert_eq!(r.issues.len(), 1);
}

#[test]
fn a_clean_target_never_reads_head_or_base() {
    let calls = Cell::new(0);
    let f = files(&[("a.lua", GOOD_LUA), ("Code/A.cs", b"class A {}\n")]);
    let r = check_contents(
        &f,
        |_| {
            calls.set(calls.get() + 1);
            Ok([None, None])
        },
        None,
    )
    .unwrap();
    assert_eq!(calls.get(), 0);
    assert!(r.issues.is_empty());
    assert_eq!(r.checked, 2);
}

#[test]
fn oversized_files_are_unchecked_and_other_extensions_are_skipped() {
    let big = vec![b' '; MAX_PARSE_BYTES + 1];
    let f = vec![
        ("big.lua".to_string(), big),
        ("readme.txt".to_string(), b"{{{".to_vec()),
        ("a.lua.bak".to_string(), b"function(".to_vec()),
    ];
    let r = check_contents(&f, |_| panic!("不该读旧版本"), None).unwrap();
    assert!(r.issues.is_empty());
    assert_eq!(r.checked, 0);
    assert_eq!(r.unchecked.len(), 1);
    assert_eq!(r.unchecked[0].layer, "syntax");
    assert_eq!(r.unchecked[0].files, vec!["big.lua".to_string()]);
}

#[test]
fn nothing_to_check_is_not_needed() {
    let f = files(&[("a.txt", b"x")]);
    let r = check_contents(&f, |_| panic!(), None).unwrap();
    assert_eq!(r.tool, SyntaxTool::NotNeeded);
    assert!(r.unchecked.is_empty());
}
