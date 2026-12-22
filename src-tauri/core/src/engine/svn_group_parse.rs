//! 按组提交 L1（语法）与 L2（名字依赖）共用的部分：按扩展名判语言、tree-sitter 解析、
//! 一次读多个 blob（计划 `2026-12-20-svn-group-commit-pr2.md` Task 1）。
//!
//! 全部只读：读 blob 走 `git cat-file --batch`，不经工作副本。内容按字节处理：用户的项目里有
//! GBK 编码的文件，tree-sitter 吃字节，名字只在显示与比较时才转字符串。

use crate::engine::git_cli::{cmdline_batches, run_git_stdin_bytes};
use crate::engine::svn_follow_disk::parse_batch;
use crate::engine::svn_group_commit::blobs_at;
use crate::error::Result;
use std::collections::{BTreeMap, BTreeSet};

/// L1 / L2 认识的语言。别的扩展名两层都跳过，也不进「没有检查」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Lua,
    CSharp,
}

/// 按扩展名（大小写不敏感）判断语言；不是 `.lua` / `.cs` 返回 None。
pub fn lang_of(path: &str) -> Option<Lang> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (_, ext) = name.rsplit_once('.')?;
    if ext.eq_ignore_ascii_case("lua") {
        Some(Lang::Lua)
    } else if ext.eq_ignore_ascii_case("cs") {
        Some(Lang::CSharp)
    } else {
        None
    }
}

/// 单个文件超过它就不解析（生成的数据表一类文件，解析慢而且没意义），进「没有检查」。
pub const MAX_PARSE_BYTES: usize = 4 * 1024 * 1024;

fn language(lang: Lang) -> tree_sitter::Language {
    match lang {
        Lang::Lua => tree_sitter_lua::LANGUAGE.into(),
        Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
    }
}

/// 解析一段内容。tree-sitter 不会因为语法错误失败（错误是树里的 ERROR / MISSING 节点）；
/// 返回 None 只在 `set_language` 失败（ABI 不配）或超过 [`MAX_PARSE_BYTES`] 时，调用方据此写「没有检查」。
pub fn parse(lang: Lang, src: &[u8]) -> Option<tree_sitter::Tree> {
    if src.len() > MAX_PARSE_BYTES {
        return None;
    }
    let mut p = tree_sitter::Parser::new();
    if let Err(e) = p.set_language(&language(lang)) {
        log::warn!("按组提交：tree-sitter 装不上 {lang:?} 语法：{e}");
        return None;
    }
    p.parse(src, None)
}

/// 一次 `git cat-file --batch` 读多个 blob，结果与 `oids` 同序；`None`（文件在那个版本里不存在）透传成 `None`。
/// 全是 `None` 时不起进程。
pub fn read_blobs(repo: &str, oids: &[Option<&str>]) -> Result<Vec<Option<Vec<u8>>>> {
    let want: Vec<&str> = oids
        .iter()
        .flatten()
        .copied()
        .collect::<BTreeSet<&str>>()
        .into_iter()
        .collect();
    if want.is_empty() {
        return Ok(vec![None; oids.len()]);
    }
    let input: String = want.iter().map(|o| format!("{o}\n")).collect();
    let out = run_git_stdin_bytes(repo, &["cat-file", "--batch"], input.as_bytes())?;
    let got = parse_batch(&out, &want)?;
    Ok(oids
        .iter()
        .map(|o| o.and_then(|o| got.get(o).cloned()))
        .collect())
}

/// 一棵树里若干路径的 blob oid（不存在的不出现在结果里）。路径按字面匹配；按命令行长度分批，
/// 路径多时不会撞上 Windows 约 32K 字符的上限。`paths` 为空时不起进程。
pub fn blobs_in_tree(repo: &str, tree: &str, paths: &[&str]) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for batch in cmdline_batches(paths) {
        let owned: Vec<String> = batch.iter().map(|p| p.to_string()).collect();
        map.extend(blobs_at(repo, tree, &owned)?);
    }
    Ok(map)
}

/// 某一层（L1 / L2）因为什么没查、涉及哪些文件。前端逐条显示在「没有检查：」后面。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unchecked {
    /// `"syntax"`（L1）或 `"names"`（L2）。
    pub layer: String,
    pub reason: String,
    pub files: Vec<String>,
}

/// 节点的 1 起行号。
pub(crate) fn line_of(row: usize) -> u32 {
    u32::try_from(row).map_or(u32::MAX, |r| r.saturating_add(1))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    //! 计划「已实测的事实」表里 tree-sitter 那几条的探针（Task 0 Step 2）：断言写的是实际观察到的形状，
    //! 将来升级 crate、形状变了会在这里先红。放在 jkk-core 里而不是 `src-tauri/tests/`：那边要直接用
    //! tree-sitter 的类型就得给 app 也加这三个依赖，否则是 ghost dependency（AGENTS.md §7.1）。
    use super::*;

    /// （kind，是不是 MISSING，起始行，结束行，（父节点 kind，父节点起始行））
    type Found = (String, bool, usize, usize, Option<(String, usize)>);

    fn errors(lang: Lang, src: &[u8]) -> Vec<Found> {
        let t = parse(lang, src).unwrap();
        let mut out = Vec::new();
        let mut stack = vec![t.root_node()];
        while let Some(n) = stack.pop() {
            if n.is_error() || n.is_missing() {
                out.push((
                    n.kind().to_string(),
                    n.is_missing(),
                    n.start_position().row + 1,
                    n.end_position().row + 1,
                    n.parent()
                        .map(|p| (p.kind().to_string(), p.start_position().row + 1)),
                ));
            }
            let mut c = n.walk();
            let kids: Vec<_> = n.children(&mut c).collect();
            stack.extend(kids.into_iter().rev());
        }
        out
    }

    #[test]
    fn abi_versions_match() {
        assert_eq!(tree_sitter::LANGUAGE_VERSION, 15);
        assert_eq!(tree_sitter::MIN_COMPATIBLE_LANGUAGE_VERSION, 13);
        for l in [Lang::Lua, Lang::CSharp] {
            assert_eq!(language(l).abi_version(), 15, "{l:?}");
            let mut p = tree_sitter::Parser::new();
            p.set_language(&language(l)).unwrap();
        }
    }

    #[test]
    fn lua_missing_end_sits_at_the_next_statement_and_its_parent_is_the_unclosed_block() {
        let src = b"local M = {}\nfunction M.a()\n  if x then\n    y()\n  end\n\nfunction M.b()\nend\nreturn M\n";
        let e = errors(Lang::Lua, src);
        assert_eq!(
            e,
            vec![(
                "end".into(),
                true,
                9,
                9,
                Some(("function_declaration".into(), 2))
            )]
        );
    }

    #[test]
    fn lua_extra_symbol_is_an_error_on_its_line() {
        let e = errors(Lang::Lua, b"local x = = 1\n");
        assert_eq!(e.len(), 1);
        assert_eq!(
            (e[0].0.as_str(), e[0].1, e[0].2, e[0].3),
            ("ERROR", false, 1, 1)
        );
    }

    #[test]
    fn lua_unclosed_while_is_one_wide_error() {
        let e = errors(Lang::Lua, b"while true do\n  x()\n\nfor i=1,2 do\nend\n");
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].0.as_str(), e[0].2, e[0].3), ("ERROR", 1, 6));
    }

    #[test]
    fn csharp_missing_brace_is_one_error_over_the_whole_file() {
        let src = b"namespace N\n{\n    class A\n    {\n        void M()\n        {\n            if (x) {\n                y();\n        }\n    }\n}\n";
        let e = errors(Lang::CSharp, src);
        assert_eq!(e.len(), 1);
        assert_eq!(
            (e[0].0.as_str(), e[0].1, e[0].2, e[0].3),
            ("ERROR", false, 1, 11)
        );
    }

    #[test]
    fn csharp_extra_symbol_is_an_error_on_its_line() {
        let e = errors(
            Lang::CSharp,
            b"class A {\n  void M() {\n    int x = ;\n  }\n}\n",
        );
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].0.as_str(), e[0].2, e[0].3), ("ERROR", 3, 3));
    }

    #[test]
    fn lua_54_syntax_and_odd_bytes_parse_clean() {
        for src in [
            &b"local x = 7 // 2\n"[..],
            b"local a <const> = 1\n",
            b"\xef\xbb\xbf#!/usr/bin/lua\nlocal s = \"\xc4\xe3\"\ngoto l\n::l::\nlocal n = 1ULL\n",
            b"local s = \"\xc4\xe3\"\r\nreturn s\r\n",
            b"",
            b"-- only a comment\n",
        ] {
            assert!(
                !parse(Lang::Lua, src).unwrap().root_node().has_error(),
                "{src:?}"
            );
        }
    }

    #[test]
    fn csharp_preprocessor_bom_crlf_and_interpolation_parse_clean() {
        let src = b"\xef\xbb\xbf#if DEBUG\r\nclass A { string s = $\"{x}\"; }\r\n#endif\r\n";
        assert!(!parse(Lang::CSharp, src).unwrap().root_node().has_error());
    }

    #[test]
    fn lang_by_extension_ignores_case_only() {
        assert_eq!(lang_of("a.lua"), Some(Lang::Lua));
        assert_eq!(lang_of("A.LUA"), Some(Lang::Lua));
        assert_eq!(lang_of("Code/A.cs"), Some(Lang::CSharp));
        assert_eq!(lang_of("Code\\A.Cs"), Some(Lang::CSharp));
        assert_eq!(lang_of("a.lua.bak"), None);
        assert_eq!(lang_of("a.csx"), None);
        assert_eq!(lang_of("Makefile"), None);
        assert_eq!(lang_of("dir.lua/x"), None);
        assert_eq!(lang_of(".lua"), Some(Lang::Lua));
    }

    #[test]
    fn oversized_input_is_not_parsed() {
        let big = vec![b' '; MAX_PARSE_BYTES + 1];
        assert!(parse(Lang::Lua, &big).is_none());
        let ok = vec![b' '; MAX_PARSE_BYTES];
        assert!(parse(Lang::Lua, &ok).is_some());
    }

    #[test]
    fn parse_flags_good_and_bad_input() {
        assert!(!parse(Lang::Lua, b"return 1\n")
            .unwrap()
            .root_node()
            .has_error());
        assert!(parse(Lang::Lua, b"function f(\n")
            .unwrap()
            .root_node()
            .has_error());
        assert!(!parse(Lang::CSharp, b"class A {}\n")
            .unwrap()
            .root_node()
            .has_error());
        assert!(parse(Lang::CSharp, b"class A {\n")
            .unwrap()
            .root_node()
            .has_error());
    }
}
