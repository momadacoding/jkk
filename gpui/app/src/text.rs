//! 行里显示的文字：时间、hash、提交标题。与 Tauri 版的 `commitDateText` / `shortHash` 对齐。

use jiff::tz::TimeZone;
use jiff::Timestamp;
use jkk_core::engine::graph::CommitNode;
use jkk_view::commit::detail::shown_time;
use jkk_view::graph::svn::SvnNode;

/// 提交图里的时间：作者时间优先（跟进重放过的提交，提交时间是跟进那一刻），见 `commitTime.ts` 的 `shownTime`。
///
/// 格式对齐 Tauri 版 `toLocaleString()` 在中文系统上的样子：`2026/12/21 08:03:07`，月、日不补零。
pub fn commit_date_text(c: &CommitNode, tz: &TimeZone) -> String {
    time_text(shown_time(c), tz)
}

/// 秒级时间戳 → 本地时间文字。
pub fn time_text(secs: i64, tz: &TimeZone) -> String {
    match Timestamp::from_second(secs) {
        Ok(ts) => ts
            .to_zoned_datetime(tz.clone())
            .strftime("%Y/%-m/%-d %H:%M:%S")
            .to_string(),
        Err(_) => "时间未知".to_string(),
    }
}

/// 复制到剪贴板的提交信息，排版照 `git show` 的头部。提交号用完整的：缩写换个仓库可能不唯一。
pub fn commit_info(c: &CommitNode, tz: &TimeZone) -> String {
    format!(
        "commit {}\nAuthor: {}\nDate:   {}\n\n{}",
        c.id,
        c.author,
        commit_date_text(c, tz),
        c.message
    )
}

/// 复制到剪贴板的 SVN 提交信息。时间是借来的就不写出去，免得被当成真的。
pub fn revision_info(c: &CommitNode, svn: &SvnNode, tz: &TimeZone) -> String {
    format!(
        "r{}\nAuthor: {}\nDate:   {}\n\n{}",
        svn.rev,
        author_text(c),
        svn_date_text(c, svn, tz),
        c.message
    )
}

pub fn svn_date_text(c: &CommitNode, svn: &SvnNode, tz: &TimeZone) -> String {
    if svn.time_unknown {
        "时间未知".to_string()
    } else {
        commit_date_text(c, tz)
    }
}

/// SVN 给的 ISO8601 时间 → 本地时间文字，认不出来的原样显示。
pub fn svn_time_text(date: &str, tz: &TimeZone) -> String {
    match date.parse::<Timestamp>() {
        Ok(ts) => time_text(ts.as_second(), tz),
        Err(_) if date.is_empty() => "时间未知".to_string(),
        Err(_) => date.to_string(),
    }
}

pub fn svn_author(author: &str) -> String {
    if author.is_empty() {
        "SVN 未返回".to_string()
    } else {
        author.to_string()
    }
}

/// SVN 没返回作者时写明，留一块空白会让人以为是匿名提交。
pub fn author_text(c: &CommitNode) -> String {
    if c.id.starts_with("svn:") {
        svn_author(&c.author)
    } else {
        c.author.clone()
    }
}

/// git 默认的 7 位缩写；SVN 节点（`svn:N`）显示 `rN`，截短 `svn:12346` 只会得到无意义的 `svn:123`。
pub fn short_hash(id: &str) -> String {
    match id.strip_prefix("svn:") {
        Some(rev) => format!("r{rev}"),
        None => id.chars().take(7).collect(),
    }
}

/// 列表里只放标题行：后端给的是 summary，这里再防一手多行。
pub fn summary_line(message: &str) -> &str {
    message.lines().next().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(time: i64, author_time: Option<i64>) -> CommitNode {
        CommitNode {
            id: "a".repeat(40),
            parents: Vec::new(),
            author: String::new(),
            time,
            author_time,
            message: String::new(),
            baseline_rev: None,
            baseline_floor: None,
            baseline_newer: None,
            baseline_gone: None,
            delivered_rev: None,
            local_only: false,
        }
    }

    #[test]
    fn date_uses_author_time_and_no_zero_padding_for_month_and_day() {
        // 2026-01-05 08:03:07 UTC
        let c = commit(0, Some(1_767_600_187));
        assert_eq!(commit_date_text(&c, &TimeZone::UTC), "2026/1/5 08:03:07");
    }

    #[test]
    fn svn_times_are_shown_like_git_ones() {
        let show = |date| svn_time_text(date, &TimeZone::UTC);
        assert_eq!(show("2026-01-05T08:03:07.123456Z"), "2026/1/5 08:03:07");
        assert_eq!(show("gibberish"), "gibberish");
        assert_eq!(show(""), "时间未知");
    }

    #[test]
    fn commit_info_has_the_full_id_and_author_time() {
        let c = commit(0, Some(1_767_600_187));
        let info = commit_info(&c, &TimeZone::UTC);
        assert!(info.starts_with(&format!("commit {}\nAuthor: ", "a".repeat(40))));
        assert!(info.contains("\nDate:   2026/1/5 08:03:07\n\n"));
    }

    #[test]
    fn date_falls_back_to_commit_time() {
        let c = commit(1_767_600_187, None);
        assert_eq!(commit_date_text(&c, &TimeZone::UTC), "2026/1/5 08:03:07");
    }

    #[test]
    fn date_follows_the_given_time_zone() {
        let east8 = TimeZone::fixed(jiff::tz::offset(8));
        let c = commit(1_767_600_187, None);
        assert_eq!(commit_date_text(&c, &east8), "2026/1/5 16:03:07");
    }

    #[test]
    fn out_of_range_time_does_not_panic() {
        assert_eq!(
            commit_date_text(&commit(i64::MAX, None), &TimeZone::UTC),
            "时间未知"
        );
    }

    #[test]
    fn what_svn_did_not_return_is_said_not_guessed() {
        let c = CommitNode {
            id: "svn:12".into(),
            ..commit(1_767_600_187, None)
        };
        let node = SvnNode {
            rev: 12,
            time_unknown: true,
            ..SvnNode::default()
        };
        let info = revision_info(&c, &node, &TimeZone::UTC);
        assert_eq!(info, "r12\nAuthor: SVN 未返回\nDate:   时间未知\n\n");
        assert_eq!(author_text(&commit(0, None)), "");
    }

    #[test]
    fn short_hash_is_seven_chars_or_svn_revision() {
        assert_eq!(short_hash("0123456789abcdef"), "0123456");
        assert_eq!(short_hash("abc"), "abc");
        assert_eq!(short_hash("svn:12346"), "r12346");
    }

    #[test]
    fn summary_is_the_first_line() {
        assert_eq!(summary_line("title\n\nbody"), "title");
        assert_eq!(summary_line(""), "");
    }
}
