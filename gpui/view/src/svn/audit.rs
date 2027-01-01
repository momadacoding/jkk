//! 服务器上有、本地没有的代码文件：什么时候去查、怎么说。移植自 `svnSync.ts` 的 `describeAudit`、`idleAuditIsDue`。

use std::time::Duration;

use jkk_core::engine::svn_server_set::ServerAudit;
use jkk_core::engine::svn_sync::{SyncStatus, SyncVerdict};

use super::sheet::{Said, Sheet, Style};
use super::Facts;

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

/// 「SVN 侧有新内容」里，有几成其实是服务器上还在、只是本地缺了的文件。缺着就跟进不了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// 全是。没有新内容可跟进
    All,
    /// 另外还有真的新内容
    Part,
}

pub fn held(facts: &Facts) -> Option<Held> {
    let (Some(ServerAudit::Missing { files, total }), Some(status)) = (&facts.audit, &facts.status)
    else {
        return None;
    };
    let SyncVerdict::ExternallyAdvanced {
        changed,
        added,
        removed,
    } = &status.verdict
    else {
        return None;
    };
    // 文件更新回来之后，提醒可能还没来得及重查：以本地现在缺的为准
    let same = removed.iter().filter(|p| files.contains(p)).count();
    if same == 0 {
        return None;
    }
    // 只列出前一些时对不全，按总数算
    let whole = if *total > files.len() { *total } else { same };
    let all = changed.is_empty() && added.is_empty() && removed.len() <= whole;
    Some(if all { Held::All } else { Held::Part })
}

/// 去掉缺的那些，剩下的才是新内容：不然同一个文件在两条里各数一遍。
pub fn without_missing(facts: &Facts, status: &SyncStatus) -> SyncStatus {
    let mut left = status.clone();
    if let (
        Some(ServerAudit::Missing { files, .. }),
        SyncVerdict::ExternallyAdvanced { removed, .. },
    ) = (&facts.audit, &mut left.verdict)
    {
        removed.retain(|p| !files.contains(p));
    }
    left
}

/// 缺着文件时，别的操作为什么做不了。
pub const HELD: &str = "服务器上有代码文件不在本地，先按顶部的提醒把它们更新回来";

/// 顶部那一行。没查成也不打扰：断网时天天弹，只会让人学会忽略它。
pub fn missing(facts: &Facts) -> Option<Said> {
    let Some(ServerAudit::Missing { files, total }) = &facts.audit else {
        return None;
    };
    let title = format!("服务器上有 {total} 个代码文件不在本地");
    let mut sheet = Sheet::new(&title);
    sheet
        .text("它们在白名单目录里，但你的磁盘上没有，git 也就没有在保护它们。")
        .gap();
    sheet.add(
        Style::Dim,
        "最常见的原因是这些目录被排除掉了（更新时把深度选成了排除，也就是 svn update --set-depth=exclude）。这时 SVN 自己的检查都显示正常。\n想要这些文件，就在 TortoiseSVN 里对上一级目录再更新一次，深度选完全递归（Fully recursive）。",
    );
    // 引擎不肯在缺着文件时录新基线，故意排除的也一样
    sheet.gap().text("更新回来之前，不能跟进 SVN 侧的新内容。");
    if held(facts).is_some() {
        sheet.text("「本地改动」里会把它们显示成已删除，不要提交那些删除。");
    }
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
        summary: "多半是目录被排除了。更新回来之前，不能跟进 SVN 侧的新内容".to_string(),
        sheet: Some(sheet),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

    use super::super::baseline::check_blocked;
    use super::super::extensions::extend_blocked;
    use super::super::{banner, Action};
    use super::*;
    use jkk_core::engine::svn_sync::{BaseMapSummary, ExternalChange};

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
        let missing = |audit: &ServerAudit| missing(&facts(Some(audit.clone()), None));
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

    fn facts(audit: Option<ServerAudit>, verdict: Option<SyncVerdict>) -> Facts {
        let status = verdict.map(|verdict| SyncStatus {
            baseline_rev: 7,
            node_revs: Vec::new(),
            verdict,
            base: BaseMapSummary {
                floor: 7,
                newer: 0,
                gone: 0,
            },
            head_behind_base: false,
            behind_paths: Vec::new(),
        });
        Facts {
            audit,
            status,
            ..Facts::default()
        }
    }

    fn lost(files: &[&str], total: usize) -> Option<ServerAudit> {
        let files = files.iter().map(ToString::to_string).collect();
        Some(ServerAudit::Missing { files, total })
    }

    fn gone(removed: &[&str], changed: bool) -> Option<SyncVerdict> {
        let change = ExternalChange {
            path: "Code/A.cs".into(),
            rev: 8,
            author: None,
        };
        Some(SyncVerdict::ExternallyAdvanced {
            changed: changed.then_some(change).into_iter().collect(),
            added: Vec::new(),
            removed: removed.iter().map(ToString::to_string).collect(),
        })
    }

    #[test]
    fn a_missing_file_is_not_new_content() {
        let of = |audit, verdict| held(&facts(audit, verdict));
        assert_eq!(of(lost(&["d"], 1), gone(&["d"], false)), Some(Held::All));
        // 另有改动，或者另有真的删掉的
        assert_eq!(of(lost(&["d"], 1), gone(&["d"], true)), Some(Held::Part));
        assert_eq!(
            of(lost(&["d"], 1), gone(&["d", "x"], false)),
            Some(Held::Part)
        );
        // 太多、没列全的
        assert_eq!(
            of(lost(&["d"], 3), gone(&["d", "e", "f"], false)),
            Some(Held::All)
        );
        // 已经更新回来了，或者基线里本来就没有它
        assert_eq!(of(lost(&["d"], 1), gone(&[], true)), None);
        assert_eq!(of(lost(&["d"], 1), gone(&["x"], false)), None);
        assert_eq!(of(None, gone(&["d"], false)), None);
    }

    /// 同一件事只说一次；跟进会被拒绝时不给「跟进」。
    #[test]
    fn the_banner_does_not_repeat_or_offer_what_will_be_refused() {
        let b = |audit, verdict| banner(&facts(audit, verdict), 0);
        assert_eq!(b(lost(&["d"], 1), gone(&["d"], false)), None);
        let part = b(lost(&["d"], 1), gone(&["d"], true)).unwrap();
        assert!(part.actions.is_empty() && part.todo.contains("更新回来"));
        // 缺的那个不算新内容
        assert!(part.title.contains("1 个") && part.files.len() == 1);
        // 还没问到服务器：照旧
        let unknown = b(None, gone(&["d"], false)).unwrap();
        assert_eq!(unknown.actions[0].0, Action::Follow);
        let f = facts(lost(&["d"], 1), gone(&["d"], false));
        assert!(missing(&f).unwrap().summary.contains("不能跟进"));
        assert_eq!(extend_blocked(&f), Some(HELD));
        assert_eq!(check_blocked(&f), Some(HELD));
    }
}
