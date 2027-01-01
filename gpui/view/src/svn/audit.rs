//! 服务器上有、本地没有的代码文件：什么时候去查、怎么说。移植自 `svnSync.ts` 的 `describeAudit`、`idleAuditIsDue`。

use std::time::Duration;

use jkk_core::engine::svn_server_set::ServerAudit;

use super::sheet::{Said, Sheet, Style};

/// 现场变了也隔这么久：它要列一遍服务器上的文件。
const GAP: Duration = Duration::from_mins(1);
/// 上次没查成（多半是断网）
const RETRY: Duration = Duration::from_mins(5);
/// 现场一直没变也查一次，防着漏看了变化
const LONGEST: Duration = Duration::from_hours(1);

/// 上一次核对。
#[derive(Debug, Clone, Copy)]
pub struct Last {
    /// 结束到现在过了多久。从开始算的话，慢的服务器一次就超过间隔，会一直问下去
    pub age: Duration,
    /// 得出过结论
    pub settled: bool,
    /// 工作副本、基线和白名单都还是那时的样子
    pub same: bool,
}

/// 再等多久去查。零就是现在。
pub fn wait(last: Option<Last>) -> Duration {
    let Some(last) = last else {
        return Duration::ZERO;
    };
    let every = match last {
        Last { settled: false, .. } => RETRY,
        Last { same: false, .. } => GAP,
        _ => LONGEST,
    };
    every.saturating_sub(last.age)
}

/// 没查成也不打扰：断网时天天弹，只会让人学会忽略它。
pub fn missing(audit: &ServerAudit) -> Option<Said> {
    let ServerAudit::Missing { files, total } = audit else {
        return None;
    };
    let title = format!("服务器上有 {total} 个代码文件不在本地");
    let mut sheet = Sheet::new(&title);
    sheet
        .text("它们在白名单目录里，但你的磁盘上没有，git 也就没有在保护它们。")
        .gap();
    sheet.add(
        Style::Dim,
        "最常见的原因是这些目录被排除掉了（更新时把深度选成了排除，也就是 svn update --set-depth=exclude）。这时 SVN 自己的检查都显示正常。\n想要这些文件，就在 TortoiseSVN 里对上一级目录再更新一次，深度选完全递归（Fully recursive）；是故意排除的，不用管。",
    );
    sheet.gap();
    for f in files {
        sheet.add(Style::Mono, f);
    }
    if *total > files.len() {
        sheet.add(
            Style::Dim,
            &format!("…共 {total} 个，只列出前 {} 个", files.len()),
        );
    }
    Some(Said {
        attention: true,
        title,
        summary: "多半是目录被排除了，git 没有在保护它们".to_string(),
        sheet: Some(sheet),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

    use super::*;

    fn last(minutes: u64, settled: bool, same: bool) -> Option<Last> {
        let age = Duration::from_mins(minutes);
        Some(Last { age, settled, same })
    }

    #[test]
    fn the_server_is_asked_no_more_than_needed() {
        assert_eq!(wait(None), Duration::ZERO);
        // 刚查过又变了：攒到一分钟
        assert_eq!(wait(last(0, true, false)), GAP);
        assert_eq!(wait(last(2, true, false)), Duration::ZERO);
        // 没变就不去
        assert_eq!(wait(last(10, true, true)), Duration::from_mins(50));
        assert_eq!(wait(last(61, true, true)), Duration::ZERO);
        // 没查成的晚点再试，变没变都一样
        assert_eq!(wait(last(2, false, false)), Duration::from_mins(3));
        assert_eq!(wait(last(5, false, true)), Duration::ZERO);
    }

    #[test]
    fn only_missing_files_are_worth_a_word() {
        assert!(missing(&ServerAudit::Matched).is_none());
        let offline = ServerAudit::NotChecked {
            reason: "offline".into(),
        };
        assert!(missing(&offline).is_none());
        let some = |total| ServerAudit::Missing {
            files: vec!["Code/Deep/D.cs".into()],
            total,
        };
        let said = missing(&some(1)).unwrap();
        assert!(said.title.contains("1 个"));
        let text = said.sheet.unwrap().plain();
        assert!(text.contains("Code/Deep/D.cs") && !text.contains("只列出"));
        let cut = missing(&some(30)).unwrap().sheet.unwrap().plain();
        assert!(cut.contains("共 30 个，只列出前 1 个"));
    }
}
