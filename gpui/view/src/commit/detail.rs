//! 提交详情面板里不涉及绘制的判断。对应 `src/components/CommitDetailView.tsx` 与
//! `src/engine/commitTime.ts`（测试对应 `tests/vitest/commitTime.test.ts`）。

use crate::graph::owners::WORKDIR_ID;
use jkk_core::engine::diff::{DiffHunk, FileDiff};
use jkk_core::engine::graph::CommitNode;

/// 给人看的时间：写下提交的时间（作者时间）。跟进、rebase 等重放时提交时间会改成当时。
///
/// 只用于显示。排序、图布局继续用 `time`。
pub fn shown_time(c: &CommitNode) -> i64 {
    c.author_time.unwrap_or(c.time)
}

/// 提交被重放改写过时，最后一次的提交时间；没改写过返回 None。
pub fn rewritten_time(c: &CommitNode) -> Option<i64> {
    c.author_time.filter(|&t| t != c.time).map(|_| c.time)
}

/// 这个提交的改动用哪个 scope 读。工作区伪行不是提交；`svn:` 节点要按基线算，阶段 4 再接。
pub fn diff_scope(id: &str) -> Option<String> {
    if id.is_empty() || id == WORKDIR_ID || id.starts_with("svn:") {
        return None;
    }
    Some(format!("commit:{id}"))
}

/// 右侧显示哪个文件：点过的那个；它不在这次改动里（换了提交）就用第一个。
pub fn active_file<'a>(files: &'a [FileDiff], picked: Option<&str>) -> Option<&'a FileDiff> {
    picked
        .and_then(|p| files.iter().find(|f| f.path == p))
        .or_else(|| files.first())
}

/// 没有可显示的行时说明原因；有行时返回 None。`hunks` 是按开关处理过的，`eol_hidden` = 有改动
/// 因为只差换行符被藏掉了。
pub fn file_note(
    file: &FileDiff,
    hunks: &[DiffHunk],
    eol_hidden: bool,
    ignore_whitespace: bool,
) -> Option<&'static str> {
    if file.binary {
        Some("二进制文件，无法按行显示")
    } else if !hunks.is_empty() {
        None
    } else if eol_hidden {
        Some("只有换行符（CRLF / LF）改动，已按设置忽略")
    } else if ignore_whitespace {
        // 不说「已忽略空白」：改名、只改权限、空的新文件同样没有 hunk，那里并没有藏掉什么
        Some("没有文本改动（忽略空白开着，只改了空白的行不显示）")
    } else {
        Some("没有文本改动")
    }
}

/// 头像里的字母。没有作者时用「?」。
pub fn avatar_letter(author: &str) -> String {
    match author.chars().next() {
        Some(c) => c.to_uppercase().collect(),
        None => "?".to_string(),
    }
}

/// 工作区伪行的文字。`count` 为 None = 还没读回来或读失败，这时不能说「没有改动」。
pub fn workdir_label(count: Option<usize>) -> String {
    match count {
        None => "Local Changes".to_string(),
        Some(0) => "No changes".to_string(),
        Some(n) => format!("{n} changes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::workdir::pseudo_commit;
    use jkk_core::engine::diff::DiffLine;

    const WRITTEN: i64 = 1_794_192_844;
    const REPLAYED: i64 = 1_795_663_503;

    fn commit(time: i64, author_time: Option<i64>) -> CommitNode {
        CommitNode {
            time,
            author_time,
            ..pseudo_commit("a", &[])
        }
    }

    fn file(path: &str) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            status: "modified".to_string(),
            old_path: None,
            binary: false,
            hunks: Vec::new(),
        }
    }

    fn hunk(origins: &str) -> DiffHunk {
        DiffHunk {
            old_start: 1,
            new_start: 1,
            header: String::new(),
            lines: origins
                .chars()
                .map(|origin| DiffLine {
                    origin,
                    content: String::new(),
                    old_lineno: None,
                    new_lineno: None,
                })
                .collect(),
        }
    }

    #[test]
    fn author_time_is_shown_when_present() {
        assert_eq!(shown_time(&commit(REPLAYED, Some(WRITTEN))), WRITTEN);
        assert_eq!(shown_time(&commit(REPLAYED, None)), REPLAYED);
    }

    #[test]
    fn commit_time_is_reported_only_when_the_two_differ() {
        assert_eq!(
            rewritten_time(&commit(REPLAYED, Some(WRITTEN))),
            Some(REPLAYED)
        );
        assert_eq!(rewritten_time(&commit(REPLAYED, None)), None);
        assert_eq!(rewritten_time(&commit(REPLAYED, Some(REPLAYED))), None);
    }

    #[test]
    fn only_git_commits_have_a_diff_scope() {
        assert_eq!(diff_scope("abc").as_deref(), Some("commit:abc"));
        assert_eq!(diff_scope(WORKDIR_ID), None);
        assert_eq!(diff_scope("svn:12"), None);
        assert_eq!(diff_scope(""), None);
    }

    #[test]
    fn a_picked_file_missing_from_this_commit_falls_back_to_the_first() {
        let files = [file("a"), file("b")];
        let path = |picked| active_file(&files, picked).map(|f| f.path.as_str());
        assert_eq!(path(Some("b")), Some("b"));
        assert_eq!(path(Some("gone")), Some("a"));
        assert_eq!(path(None), Some("a"));
        assert!(active_file(&[], Some("a")).is_none());
    }

    #[test]
    fn a_file_without_lines_says_why() {
        let mut f = file("a");
        assert_eq!(file_note(&f, &[], false, false), Some("没有文本改动"));
        assert_eq!(
            file_note(&f, &[], true, true),
            Some("只有换行符（CRLF / LF）改动，已按设置忽略")
        );
        assert_eq!(
            file_note(&f, &[], false, true),
            Some("没有文本改动（忽略空白开着，只改了空白的行不显示）")
        );
        // 藏掉一部分、还剩一部分时照常显示
        assert_eq!(file_note(&f, &[hunk("+")], true, true), None);
        f.binary = true;
        assert_eq!(
            file_note(&f, &[], false, false),
            Some("二进制文件，无法按行显示")
        );
    }

    #[test]
    fn avatar_uses_the_first_letter_or_a_question_mark() {
        assert_eq!(avatar_letter("alice"), "A");
        assert_eq!(avatar_letter("中文"), "中");
        assert_eq!(avatar_letter(""), "?");
    }

    #[test]
    fn an_unread_status_is_not_reported_as_no_changes() {
        assert_eq!(workdir_label(None), "Local Changes");
        assert_eq!(workdir_label(Some(0)), "No changes");
        assert_eq!(workdir_label(Some(3)), "3 changes");
    }
}
