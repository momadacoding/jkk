#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 按组提交 L2（计划 `2026-12-20-svn-group-commit-pr2.md` Task 4）：定义与引用的抽取、grep 输出解析、分批。
//! 用 fixture 走预检的用例（spec 用例 18）在 `svn_group_commit.rs`。

use app_lib::engine::svn_group_names::{defs_and_refs, name_batches, parse_grep, NameDependency};
use app_lib::engine::svn_group_parse::Lang;

fn defs(lang: Lang, src: &str) -> Vec<(String, String)> {
    defs_and_refs(lang, src.as_bytes())
        .unwrap()
        .0
        .into_iter()
        .collect()
}
fn refs(lang: Lang, src: &str) -> Vec<String> {
    defs_and_refs(lang, src.as_bytes())
        .unwrap()
        .1
        .into_keys()
        .collect()
}
fn names(v: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = v
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    v.sort();
    v
}

#[test]
fn lua_definitions() {
    let src = "local helper = 1\n\
               local function lf() local inner = 2 end\n\
               function Util.NewFromB() end\n\
               function B:Show() end\n\
               function g() end\n\
               G = 1\n\
               t.k = 2\n\
               local T = { key = 1, [\"s\"] = 2 }\n\
               local f = function() local hidden = 3 end\n\
               if x then local notTop = 1 end\n";
    assert_eq!(
        defs(Lang::Lua, src),
        names(&[
            ("helper", "helper"),
            ("lf", "lf"),
            ("NewFromB", "Util.NewFromB"),
            ("Show", "B:Show"),
            ("g", "g"),
            ("G", "G"),
            ("k", "t.k"),
            ("T", "T"),
            ("key", "key"),
            ("f", "f"),
        ])
    );
}

#[test]
fn lua_references_include_every_segment_but_not_definition_names() {
    let r = refs(
        Lang::Lua,
        "self.view:Show()\na.b.c()\nfunction Util.NewFromB() return M end\n",
    );
    assert_eq!(
        r,
        vec!["M", "Show", "Util", "a", "b", "c", "self", "view"]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    );
}

#[test]
fn csharp_definitions_and_references() {
    let src = "namespace N {\n\
               public class A {\n\
                 public int P { get; set; }\n\
                 int f1, f2;\n\
                 public event System.Action E;\n\
                 public void M() { Util.NewFromB(x.y); }\n\
               }\n\
               enum K { One, Two }\n\
               struct S {}\n\
               interface I {}\n\
               record R(int a);\n\
               delegate void D();\n\
               }\n";
    let d: Vec<String> = defs(Lang::CSharp, src)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    let mut want: Vec<String> = [
        "A", "P", "f1", "f2", "E", "M", "K", "One", "Two", "S", "I", "R", "D",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    want.sort();
    assert_eq!(d, want);
    let r = refs(Lang::CSharp, src);
    for name in ["Util", "NewFromB", "x", "y", "System", "Action", "N", "a"] {
        assert!(r.contains(&name.to_string()), "{name}: {r:?}");
    }
    for name in ["A", "P", "M", "One"] {
        assert!(!r.contains(&name.to_string()), "{name} 是定义名，不算引用");
    }
}

#[test]
fn reference_line_is_the_first_use() {
    let (_, r) = defs_and_refs(Lang::Lua, b"-- x\nlocal a = 1\nfoo()\nfoo()\n").unwrap();
    assert_eq!(r["foo"], 3);
}

#[test]
fn grep_output_with_colons_spaces_and_repeats() {
    let tree = "a810f78d6635b0e0999bd51ad6f34c8dacd11fe7";
    let out = format!(
        "{tree}:Code/a.lua\0Show\n{tree}:Code/a.lua\0Show\n{tree}:Code/x:y z.lua\0NewFromB\n"
    );
    let c = parse_grep(tree, out.as_bytes()).unwrap();
    assert_eq!(c[&("Code/a.lua".to_string(), "Show".to_string())], 2);
    assert_eq!(
        c[&("Code/x:y z.lua".to_string(), "NewFromB".to_string())],
        1
    );
    assert!(parse_grep(tree, b"").unwrap().is_empty());
    assert!(parse_grep(tree, b"garbage\n").is_err());
    assert!(parse_grep(tree, format!("{tree}:a.lua\0Show").as_bytes()).is_err());
}

#[test]
fn batches_respect_the_budget_and_never_drop_names() {
    let all: Vec<String> = (0..300).map(|i| format!("Name{i:04}")).collect();
    let refs: Vec<&str> = all.iter().map(String::as_str).collect();
    let b = name_batches(&refs, 100);
    assert!(b.len() > 1);
    assert!(b.iter().all(|x| !x.is_empty()));
    assert_eq!(b.concat(), all);
    assert!(name_batches(&[], 100).is_empty());
    assert_eq!(name_batches(&refs, 1_000_000).len(), 1);
}

#[test]
fn key_matches_the_frontend_format() {
    let d = NameDependency {
        name: "NewFromB".into(),
        qualified: "Util.NewFromB".into(),
        used_in: "main.lua".into(),
        used_line: 3,
        defined_in: "Code/Util.lua".into(),
        defined_by: None,
        elsewhere: 0,
    };
    assert_eq!(d.key(), "NewFromB\0main.lua");
    assert_eq!(
        serde_json::to_value(&d).unwrap(),
        serde_json::json!({
            "name": "NewFromB", "qualified": "Util.NewFromB", "usedIn": "main.lua", "usedLine": 3,
            "definedIn": "Code/Util.lua", "definedBy": null, "elsewhere": 0
        })
    );
}
