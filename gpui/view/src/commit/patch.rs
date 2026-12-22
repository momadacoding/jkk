//! 把引擎给的结构化 diff 转成 unified patch 文本：gpui-component 的 `Diff` 控件只收 patch。
//!
//! 与解析器的往返测试在 `gpui/app/src/prepare.rs`，那边才有解析器可用。

use crate::diff::eol::section;
use crate::diff::invisible::Marks;
use jkk_core::engine::diff::{DiffHunk, FileDiff};
use std::fmt::Write as _;

/// 一行最多给控件这么多字节，再长就截断并写明。
///
/// 控件在界面线程上量最宽的几行：压缩过的 JS、单行大 JSON 一行就有几 MB，不截的话界面会卡
/// 一秒左右，之后每次重绘还要几十毫秒。
const MAX_LINE_BYTES: usize = 10_000;

/// 一个文件的 patch。没有 hunk（二进制、纯改名、空文件）时返回空串，由 `file_note` 说明。
/// 给了 `marks` 就把不可见字符标出来。
pub fn patch_text(file: &FileDiff, marks: Option<&Marks>) -> String {
    if file.hunks.is_empty() {
        return String::new();
    }
    let has = |origin: char| {
        file.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .any(|l| l.origin == origin || l.origin == ' ')
    };
    let mut out = String::new();
    // 只有这一侧真的没有行时才写 /dev/null：写了却有行，解析器会报错
    let old = if file.status == "added" && !has('-') {
        "/dev/null".to_string()
    } else {
        quoted("a/", file.old_path.as_deref().unwrap_or(&file.path))
    };
    let new = if file.status == "deleted" && !has('+') {
        "/dev/null".to_string()
    } else {
        quoted("b/", &file.path)
    };
    // 往 String 里写不会失败
    let _ = write!(out, "--- {old}\n+++ {new}\n");
    for hunk in &file.hunks {
        push_hunk(&mut out, hunk, marks);
    }
    out
}

fn push_hunk(out: &mut String, hunk: &DiffHunk, marks: Option<&Marks>) {
    let count = |origin: char| {
        hunk.lines
            .iter()
            .filter(|l| l.origin == origin || l.origin == ' ')
            .count()
    };
    // 行数按实际的行重算：解析器按声明的行数读，差一行就整份解析失败
    let _ = writeln!(
        out,
        "@@ -{},{} +{},{} @@{}",
        hunk.old_start,
        count('-'),
        hunk.new_start,
        count('+'),
        section(&hunk.header),
    );
    for line in &hunk.lines {
        out.push(line.origin);
        push_content(out, &line.content, marks);
        out.push('\n');
    }
}

fn push_content(out: &mut String, content: &str, marks: Option<&Marks>) {
    // 标记符号一个占 3 字节，按标完之后最长可能有多长来算，免得上限被它撑破
    let limit = MAX_LINE_BYTES / if marks.is_some() { 4 } else { 1 };
    let mut push = |text: &str| match marks {
        Some(marks) => out.push_str(&marks.apply(text)),
        None => out.push_str(text),
    };
    if content.len() <= limit {
        push(content);
        return;
    }
    let mut end = limit;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    let (shown, hidden) = content.split_at(end);
    push(shown);
    let _ = write!(out, " …（这一行太长，后面 {} 字节没有显示）", hidden.len());
}

/// 路径一律按 git 的写法加引号：不加的话，解析器会在制表符处截断路径。
fn quoted(prefix: &str, path: &str) -> String {
    let mut out = format!("\"{prefix}");
    for c in path.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jkk_core::engine::diff::DiffLine;

    fn hunk(old_start: u32, new_start: u32, header: &str, lines: &[&str]) -> DiffHunk {
        DiffHunk {
            old_start,
            new_start,
            header: header.to_string(),
            lines: lines
                .iter()
                .map(|l| DiffLine {
                    origin: l.chars().next().unwrap_or(' '),
                    content: l.chars().skip(1).collect(),
                    old_lineno: None,
                    new_lineno: None,
                })
                .collect(),
        }
    }

    fn file(path: &str, status: &str, hunks: Vec<DiffHunk>) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            status: status.to_string(),
            old_path: None,
            binary: false,
            hunks,
        }
    }

    #[test]
    fn writes_headers_counts_and_lines() {
        let f = file(
            "src/a.rs",
            "modified",
            vec![hunk(
                3,
                3,
                "@@ -3,2 +3,3 @@ fn main()",
                &[" x", "-y", "+z", "+w"],
            )],
        );
        assert_eq!(
            patch_text(&f, None),
            "--- \"a/src/a.rs\"\n+++ \"b/src/a.rs\"\n@@ -3,2 +3,3 @@ fn main()\n x\n-y\n+z\n+w\n"
        );
    }

    #[test]
    fn added_and_deleted_files_have_one_missing_side() {
        let added = file("n", "added", vec![hunk(0, 1, "@@ -0,0 +1 @@", &["+x"])]);
        assert!(
            patch_text(&added, None).starts_with("--- /dev/null\n+++ \"b/n\"\n@@ -0,0 +1,1 @@\n")
        );
        let deleted = file("n", "deleted", vec![hunk(1, 0, "@@ -1 +0,0 @@", &["-x"])]);
        assert!(
            patch_text(&deleted, None).starts_with("--- \"a/n\"\n+++ /dev/null\n@@ -1,1 +0,0 @@\n")
        );
    }

    #[test]
    fn a_rename_uses_the_old_path_on_the_old_side() {
        let mut f = file("new", "renamed", vec![hunk(1, 1, "", &["-x", "+y"])]);
        f.old_path = Some("old".to_string());
        assert!(patch_text(&f, None).starts_with("--- \"a/old\"\n+++ \"b/new\"\n"));
    }

    #[test]
    fn special_characters_in_paths_are_escaped() {
        assert_eq!(
            quoted("a/", "x\ty \"z\"\\中"),
            "\"a/x\\ty \\\"z\\\"\\\\中\""
        );
    }

    #[test]
    fn an_overlong_line_is_cut_at_a_character_and_says_so() {
        let long = format!("+{}", "中".repeat(MAX_LINE_BYTES));
        let f = file("a.json", "modified", vec![hunk(1, 1, "", &[&long, " x"])]);
        let patch = patch_text(&f, None);
        assert!(patch.len() < MAX_LINE_BYTES + 300);
        // 「中」占 3 字节，10000 不是 3 的倍数，正好落在字符中间
        assert!(patch.contains("中 …（这一行太长，后面 20001 字节没有显示）\n x\n"));

        // 标了不可见字符也不超过上限
        let blank = format!("+{}", " \t".repeat(MAX_LINE_BYTES));
        let f = file("a", "modified", vec![hunk(1, 1, "", &[&blank])]);
        let marks = Marks::for_hunks(&f.hunks);
        assert!(patch_text(&f, Some(&marks)).len() < MAX_LINE_BYTES + 300);

        let fits = "a".repeat(MAX_LINE_BYTES);
        let f = file(
            "a",
            "modified",
            vec![hunk(1, 1, "", &[&format!("+{fits}")])],
        );
        assert!(patch_text(&f, None).ends_with(&format!("+{fits}\n")));
    }

    #[test]
    fn no_hunks_is_an_empty_patch() {
        assert_eq!(patch_text(&file("a", "modified", Vec::new()), None), "");
    }
}
