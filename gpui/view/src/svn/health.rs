//! 体检结论怎么说。移植自 `src/engine/svnInit.ts` 的 `describeHealth`。

use jkk_core::engine::svn_health::Health;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    /// 要留意，不挡路
    Warn,
    Bad,
}

/// 一段说明：一行标题，下面是可能很长的详情。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub tone: Tone,
    pub title: String,
    pub detail: String,
}

/// 没核对到的文件最多列几个。
const LISTED: usize = 10;

pub fn describe_health(h: &Health) -> Note {
    match h {
        Health::Verified { rev, unverified } if unverified.is_empty() => Note {
            tone: Tone::Good,
            title: format!("基线已通过体检（r{rev}）"),
            detail: "基线内容与服务器上该 revision 一致。".into(),
        },
        // 不能笼统说「一致」：没核对到的那些正是用户手上在改的
        Health::Verified { rev, unverified } => {
            let n = unverified.len();
            let mut lines = vec![
                format!("基线内容与服务器上该 revision 一致，这 {n} 个文件除外：这次没法核对，它们在基线上对不对仍然未知。比如服务器上还没有的新文件，或者单独更新过、版本比基线新的文件。"),
                String::new(),
            ];
            lines.extend(unverified.iter().take(LISTED).cloned());
            if n > LISTED {
                lines.push(format!("…还有 {} 个", n - LISTED));
            }
            Note {
                tone: Tone::Good,
                title: format!("基线已通过体检（r{rev}，{n} 个文件未覆盖）"),
                detail: lines.join("\n"),
            }
        }
        // 全列出来：要不要重建就看它，别处看不到
        Health::Lying { files } => Note {
            tone: Tone::Bad,
            title: format!("基线与服务器不符，共 {} 处", files.len()),
            detail: files.join("\n"),
        },
        Health::NotChecked { reason } => Note {
            tone: Tone::Warn,
            title: "基线未经体检".into(),
            detail: format!("没能连上服务器核对，这不代表基线有问题。原因：{reason}"),
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;

    fn verified(n: usize) -> Note {
        let unverified = (0..n).map(|i| format!("Code/F{i}.cs")).collect();
        describe_health(&Health::Verified { rev: 9, unverified })
    }

    #[test]
    fn full_coverage_says_nothing_extra() {
        let n = verified(0);
        assert_eq!(n.tone, Tone::Good);
        assert_eq!(n.title, "基线已通过体检（r9）");
        assert_eq!(n.detail, "基线内容与服务器上该 revision 一致。");
    }

    #[test]
    fn partial_coverage_is_never_claimed_as_full() {
        let n = verified(2);
        assert!(n.title.contains("2 个文件未覆盖"));
        assert!(n.detail.contains("除外") && n.detail.contains("仍然未知"));
        assert!(n.detail.contains("Code/F1.cs"));
        let n = verified(LISTED + 7);
        assert!(n.detail.contains("…还有 7 个"));
        assert!(!n.detail.contains(&format!("Code/F{LISTED}.cs")));
    }

    #[test]
    fn a_wrong_baseline_lists_every_file() {
        let files: Vec<String> = (0..300).map(|i| format!("Code/F{i}.cs")).collect();
        let n = describe_health(&Health::Lying {
            files: files.clone(),
        });
        assert_eq!(n.tone, Tone::Bad);
        assert!(n.title.contains("300"));
        assert_eq!(n.detail.lines().collect::<Vec<_>>(), files);
    }

    #[test]
    fn unreachable_is_neither_good_nor_bad() {
        let n = describe_health(&Health::NotChecked {
            reason: "offline".into(),
        });
        assert_eq!(n.tone, Tone::Warn);
        assert!(n.title.contains("未经体检") && n.detail.contains("offline"));
    }
}
