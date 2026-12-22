//! 按组提交 L1：拆开之后只含这一组改动的文件（T 版本）还能不能解析（计划
//! `2026-12-20-svn-group-commit-pr2.md` Task 2，spec §5.2）。只读。
//!
//! **只拦拆分造成的错误**：只有 T 出错、HEAD 与 BASE 都没错时才报。项目里原本就解析不了的文件不拦
//! （HEAD 坏了：用户自己的问题；BASE 坏了：服务器上本来就是坏的）。T 没错就不读、不解析 HEAD 与 BASE，
//! 多数情况每个文件只解析一次。
//!
//! 配了 LuaJIT 时 Lua 文件以它为准（spec §5.2「裁决」），LuaJIT 出问题时退回 tree-sitter 并写进「没有检查」。

use crate::engine::svn_group_luajit::{luajit_check, Luajit};
use crate::engine::svn_group_parse::{lang_of, line_of, parse, read_blobs, Lang, Unchecked};
use crate::error::Result;

pub const SOURCE_LUAJIT: &str = "luajit";
pub const SOURCE_TREE_SITTER: &str = "treeSitter";

/// 每个文件最多报几处：后面的多半是同一处错误的连锁反应。
pub const MAX_ISSUES_PER_FILE: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyntaxIssue {
    pub path: String,
    /// 1 起。tree-sitter 只给得出一个大范围时（C# 少 `}`、Lua 块没闭合）`end_line` > `line`，
    /// 前端显示成「第 a–b 行之间」，不假装给出精确行号。
    pub line: u32,
    pub end_line: u32,
    /// 不含路径，前端拼成「main.lua 第 2 行的 function 没有对应的 end（LuaJIT）」。
    pub message: String,
    /// [`SOURCE_LUAJIT`] 或 [`SOURCE_TREE_SITTER`]：前端注明是谁说的。
    pub source: String,
}

/// 这一层用什么查的。前端写在「检查」区最后一行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxTool {
    LuaJit,
    TreeSitter,
    /// F 里没有 `.lua` / `.cs`：前端不显示这一层。
    NotNeeded,
}

impl SyntaxTool {
    pub fn as_str(self) -> &'static str {
        match self {
            SyntaxTool::LuaJit => "luajit",
            SyntaxTool::TreeSitter => "treeSitter",
            SyntaxTool::NotNeeded => "notNeeded",
        }
    }
}

/// F 里一个文件的三个 blob。HEAD 在 F 里总有（PR1 的预检保证）；BASE 在新增文件上是 None。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxInput {
    pub path: String,
    pub target: String,
    pub head: Option<String>,
    pub base: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxReport {
    pub issues: Vec<SyntaxIssue>,
    pub tool: SyntaxTool,
    pub unchecked: Vec<Unchecked>,
    /// 查过的文件数（`.lua` / `.cs`，且没进「没有检查」的）。
    pub checked: usize,
}

/// 一个文件的结论。
enum Verdict {
    Clean,
    Broken(Vec<SyntaxIssue>),
    /// 没法查（超过大小上限、语法装不上）。
    Unknown,
}

/// 查一个版本。LuaJIT 出问题时退回 tree-sitter，并把原因交给 `lj_failed`。
fn verdict(
    lang: Lang,
    path: &str,
    src: &[u8],
    luajit: Option<&Luajit>,
    lj_failed: &mut Option<String>,
) -> Verdict {
    if let (Lang::Lua, Some(lj)) = (lang, luajit) {
        if lj_failed.is_none() {
            match luajit_check(lj, path, src) {
                Ok(None) => return Verdict::Clean,
                Ok(Some(i)) => return Verdict::Broken(vec![i]),
                Err(e) => *lj_failed = Some(e.message),
            }
        }
    }
    match tree_sitter_issues(lang, path, src) {
        Some(v) if v.is_empty() => Verdict::Clean,
        Some(v) => Verdict::Broken(v),
        None => Verdict::Unknown,
    }
}

/// 旧版本（HEAD、BASE）是不是都没错。原本就坏（或查不了）的不是拆分造成的，不拦。
fn older_clean(
    lang: Lang,
    path: &str,
    olds: &[Option<Vec<u8>>; 2],
    luajit: Option<&Luajit>,
    lj_failed: &mut Option<String>,
) -> bool {
    olds.iter()
        .flatten()
        .all(|old| matches!(verdict(lang, path, old, luajit, lj_failed), Verdict::Clean))
}

/// 只看「T 出错、HEAD 与 BASE 都没错」。`older` 只在 T 出错时才调用（读 HEAD 与 BASE 的内容）。
///
/// 三个版本用同一把尺子：LuaJIT 判完 T、查旧版本时才出问题的，T 的结论作废，三个都由 tree-sitter 重判。
/// 不然 T 按严的、旧版本按松的，文件里原本就有的写法（`//`）会被当成拆分造成的而误拦。
fn judge(
    lang: Lang,
    path: &str,
    target: &[u8],
    older: impl FnOnce() -> Result<[Option<Vec<u8>>; 2]>,
    luajit: Option<&Luajit>,
    lj_failed: &mut Option<String>,
) -> Result<Verdict> {
    let mut issues = match verdict(lang, path, target, luajit, lj_failed) {
        Verdict::Broken(i) => i,
        other => return Ok(other),
    };
    let olds = older()?;
    let failed_before = lj_failed.is_some();
    let mut clean = older_clean(lang, path, &olds, luajit, lj_failed);
    if !failed_before && lj_failed.is_some() {
        issues = match verdict(lang, path, target, None, lj_failed) {
            Verdict::Broken(i) => i,
            other => return Ok(other),
        };
        clean = older_clean(lang, path, &olds, None, lj_failed);
    }
    Ok(if clean {
        Verdict::Broken(issues)
    } else {
        Verdict::Clean
    })
}

/// 内容都已在手的版本，测试与 [`check_syntax`] 共用。`older` 按文件下标读 HEAD 与 BASE。
pub fn check_contents(
    files: &[(String, Vec<u8>)],
    mut older: impl FnMut(usize) -> Result<[Option<Vec<u8>>; 2]>,
    luajit: Option<&Luajit>,
) -> Result<SyntaxReport> {
    let mut report = SyntaxReport {
        issues: Vec::new(),
        tool: SyntaxTool::NotNeeded,
        unchecked: Vec::new(),
        checked: 0,
    };
    let mut lj_failed: Option<String> = None;
    let mut has_lua = false;
    let mut too_big = Vec::new();
    for (i, (path, target)) in files.iter().enumerate() {
        let Some(lang) = lang_of(path) else {
            continue;
        };
        has_lua |= lang == Lang::Lua;
        if report.tool == SyntaxTool::NotNeeded {
            report.tool = SyntaxTool::TreeSitter;
        }
        match judge(lang, path, target, || older(i), luajit, &mut lj_failed)? {
            Verdict::Clean => report.checked += 1,
            Verdict::Broken(v) => {
                report.checked += 1;
                report.issues.extend(v);
            }
            Verdict::Unknown => too_big.push(path.clone()),
        }
    }
    if has_lua && luajit.is_some() {
        match &lj_failed {
            None => report.tool = SyntaxTool::LuaJit,
            Some(why) => report.unchecked.push(Unchecked {
                layer: "syntax".into(),
                reason: format!("LuaJIT 没用上（{why}），Lua 文件的语法只用 tree-sitter 查了"),
                files: Vec::new(),
            }),
        }
    }
    if !too_big.is_empty() {
        report.unchecked.push(Unchecked {
            layer: "syntax".into(),
            reason: format!(
                "文件超过 {} MiB（或解析器装不上），没有解析",
                crate::engine::svn_group_parse::MAX_PARSE_BYTES / 1024 / 1024
            ),
            files: too_big,
        });
    }
    Ok(report)
}

/// L1 入口：读 T 的内容逐个查，T 出错的再读 HEAD 与 BASE。
pub fn check_syntax(
    repo: &str,
    files: &[SyntaxInput],
    luajit: Option<&Luajit>,
) -> Result<SyntaxReport> {
    let wanted: Vec<&SyntaxInput> = files
        .iter()
        .filter(|f| lang_of(&f.path).is_some())
        .collect();
    let targets = read_blobs(
        repo,
        &wanted
            .iter()
            .map(|f| Some(f.target.as_str()))
            .collect::<Vec<_>>(),
    )?;
    let contents: Vec<(String, Vec<u8>)> = wanted
        .iter()
        .zip(targets)
        .map(|(f, b)| (f.path.clone(), b.unwrap_or_default()))
        .collect();
    check_contents(
        &contents,
        |i| {
            let f = wanted[i];
            let got = read_blobs(repo, &[f.head.as_deref(), f.base.as_deref()])?;
            let mut it = got.into_iter();
            Ok([it.next().flatten(), it.next().flatten()])
        },
        luajit,
    )
}

/// tree-sitter 的报错（前 [`MAX_ISSUES_PER_FILE`] 个）。None = 没法解析。
pub fn tree_sitter_issues(lang: Lang, path: &str, src: &[u8]) -> Option<Vec<SyntaxIssue>> {
    let tree = parse(lang, src)?;
    let root = tree.root_node();
    if !root.has_error() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    // 深度优先、先序；ERROR 节点不往里走：里面的 MISSING 是同一处错误
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if out.len() >= MAX_ISSUES_PER_FILE {
            break;
        }
        if n.is_missing() {
            out.push(missing_issue(path, n));
            continue;
        }
        if n.is_error() {
            out.push(error_issue(path, n));
            continue;
        }
        if !n.has_error() {
            continue;
        }
        let mut c = n.walk();
        let kids: Vec<_> = n.children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    Some(out)
}

fn issue(path: &str, line: u32, end_line: u32, message: String) -> SyntaxIssue {
    SyntaxIssue {
        path: path.to_string(),
        line,
        end_line,
        message,
        source: SOURCE_TREE_SITTER.to_string(),
    }
}

/// 块的 kind → 写法里的关键字。
fn block_word(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "function_declaration" | "function_definition" => "function",
        "if_statement" => "if",
        "for_statement" | "for_generic_clause" | "for_numeric_clause" => "for",
        "while_statement" => "while",
        "do_statement" => "do",
        _ => return None,
    })
}

fn missing_issue(path: &str, n: tree_sitter::Node) -> SyntaxIssue {
    let kind = n.kind();
    if kind == "end" {
        if let Some(p) = n.parent() {
            if let Some(word) = block_word(p.kind()) {
                let line = line_of(p.start_position().row);
                return issue(
                    path,
                    line,
                    line,
                    format!("第 {line} 行的 {word} 没有对应的 end"),
                );
            }
        }
    }
    let line = line_of(n.start_position().row);
    issue(path, line, line, format!("第 {line} 行缺少 {kind}"))
}

fn error_issue(path: &str, n: tree_sitter::Node) -> SyntaxIssue {
    let start = n.start_position();
    let end = n.end_position();
    let line = line_of(start.row);
    // 结束在下一行行首（换行符算进来了）时，最后一行是上一行
    let end_row = if end.column == 0 && end.row > start.row {
        end.row - 1
    } else {
        end.row
    };
    let end_line = line_of(end_row);
    if end_line > line {
        issue(
            path,
            line,
            end_line,
            format!("第 {line}–{end_line} 行之间括号或块不配对"),
        )
    } else {
        issue(path, line, line, format!("第 {line} 行有解析不了的写法"))
    }
}
