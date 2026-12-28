//! 分支上的 PR 编号徽章。移植自 `src/engine/prs.ts`，测试对应 `tests/vitest/prs.test.ts`。

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use jkk_core::engine::github::PullRequest;

/// 徽章的样子。已合并的几种按「删分支会不会丢东西」分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Open,
    Draft,
    /// 分支就停在合并点上
    Merged,
    /// 合并之后本地又有新提交，删了会丢
    Ahead,
    /// 合并点比本地新，删了不丢
    Behind,
    Diverged,
    /// 对不上合并点，又判断不了方向，按会丢处理
    Unknown,
    /// 合进了父 PR 的分支，而父 PR 更早就合并了：改动没进主干，gh 照样说已合并
    Stranded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub variant: Variant,
    /// 符号不是装饰：徽章底色跟着车道变，单靠字色分不开
    pub label: String,
    pub tooltip: String,
}

/// 一批 PR 建好的索引，画每一行时直接查。
#[derive(Default)]
pub struct PrIndex {
    prs: Vec<PullRequest>,
    /// 分支名 → 徽章显示的那个 PR
    shown: HashMap<String, usize>,
    /// 分支名 → 从它开出的本仓库 PR。fork 的不收：它们的分支常常也叫 main
    by_head: HashMap<String, Vec<usize>>,
}

/// 关闭未合并的不显示。
fn priority(pr: &PullRequest) -> u8 {
    match pr.state.as_str() {
        "OPEN" => 2,
        "MERGED" => 1,
        _ => 0,
    }
}

impl PrIndex {
    pub fn new(prs: Vec<PullRequest>) -> Self {
        let mut shown: HashMap<String, usize> = HashMap::new();
        let mut by_head: HashMap<String, Vec<usize>> = HashMap::new();
        for (ix, pr) in prs.iter().enumerate() {
            let head = pr.head_ref_name.trim();
            if priority(pr) == 0 || head.is_empty() {
                continue;
            }
            if !pr.is_cross_repository {
                by_head.entry(head.to_string()).or_default().push(ix);
            }
            // 开着的优先，同状态取编号大的
            let better = shown
                .get(head)
                .and_then(|old| prs.get(*old))
                .is_none_or(|old| (priority(pr), pr.number) > (priority(old), old.number));
            if better {
                shown.insert(head.to_string(), ix);
            }
        }
        PrIndex {
            prs,
            shown,
            by_head,
        }
    }

    pub fn all(&self) -> &[PullRequest] {
        &self.prs
    }

    /// 从这条分支开出的本仓库 PR。
    pub fn from_branch(&self, head: &str) -> impl Iterator<Item = &PullRequest> {
        let list = self.by_head.get(head).into_iter().flatten();
        list.filter_map(|ix| self.prs.get(*ix))
    }

    fn shown_for(&self, name: &str) -> Option<&PullRequest> {
        // 只标本地分支：远程那个标签常在同一行，两边都标是重复
        let branch = name.strip_prefix("refs/heads/")?;
        self.prs.get(*self.shown.get(branch)?)
    }

    /// `name` 是 ref 全名，`tip` 是它指着的提交。
    pub fn badge(&self, name: &str, tip: &str) -> Option<Badge> {
        let pr = self.shown_for(name)?;
        let badge = relation_badge(pr, tip);
        let Some((via, root)) = self.stranded_on(pr, &mut HashSet::new()) else {
            return Some(badge);
        };
        let route = if via.number == root.number {
            format!("而 #{} 在它之前就已经合并了。", root.number)
        } else {
            format!(
                "#{} 后来合并了，但它也困在已经先合并的 PR #{} 的分支上。",
                via.number, root.number
            )
        };
        // 本地多出的提交照样要说：另开 PR 时漏掉它们一样会丢
        let extra = match badge.tooltip.split_once('\n') {
            Some((_, rest)) if badge.variant != Variant::Merged => format!("\n另外：{rest}"),
            _ => String::new(),
        };
        Some(Badge {
            variant: Variant::Stranded,
            label: format!("✓#{}!", pr.number),
            tooltip: format!(
                "已合并的 PR #{}: {}\n合进的是 {}（PR #{} 的分支），{route}\n\
                 按 PR 记录，这个 PR 的改动没有随 #{} 进入 {}，只留在那条分支上——\
                 删分支前先确认，需要的话另开 PR。{extra}",
                pr.number, pr.title, pr.base_ref_name, via.number, root.number, root.base_ref_name,
            ),
        })
    }

    /// 改动是不是困在父 PR 的分支上：返回它合进的那个 PR，和更早合并、没把它带走的那个。
    ///
    /// 任何一个父 PR 还开着、或在它之后合并且自己没被困住，改动就算进去了。
    /// 缺合并时间、同一秒合并、互相指向的坏数据都不下结论。
    fn stranded_on<'a>(
        &'a self,
        pr: &PullRequest,
        seen: &mut HashSet<u64>,
    ) -> Option<(&'a PullRequest, &'a PullRequest)> {
        if pr.state != "MERGED" || pr.base_ref_name.is_empty() {
            return None;
        }
        let mine = merged_time(pr)?;
        let mut parents: Vec<&PullRequest> = self
            .from_branch(&pr.base_ref_name)
            .filter(|p| p.number != pr.number)
            .collect();
        parents.sort_by_key(|p| std::cmp::Reverse(p.number));
        seen.insert(pr.number);
        let mut found = None;
        for parent in parents {
            if parent.state != "MERGED" || seen.contains(&parent.number) {
                return None;
            }
            let theirs = merged_time(parent)?;
            if theirs == mine {
                return None;
            }
            let root = if theirs < mine {
                parent
            } else {
                self.stranded_on(parent, seen)?.1
            };
            found = found.or(Some((parent, root)));
        }
        found
    }
}

pub fn merged_time(pr: &PullRequest) -> Option<Timestamp> {
    pr.merged_at.as_deref()?.parse().ok()
}

/// 本地分支相对合并点的位置。
fn variant_of(pr: &PullRequest, tip: &str) -> Variant {
    if pr.state != "MERGED" {
        return if pr.is_draft {
            Variant::Draft
        } else {
            Variant::Open
        };
    }
    // 老版本 gh 不给合并点：宁可少一个提示，也不凭空报警
    if pr.head_ref_oid.is_empty() || pr.head_ref_oid.eq_ignore_ascii_case(tip) {
        return Variant::Merged;
    }
    match &pr.local_relation {
        // 结论是对着当时的分支头算的，分支动过就作废
        Some(rel) if rel.tip.eq_ignore_ascii_case(tip) => match (rel.ahead, rel.behind) {
            (0, 0) => Variant::Unknown,
            (_, 0) => Variant::Ahead,
            (0, _) => Variant::Behind,
            _ => Variant::Diverged,
        },
        _ => Variant::Unknown,
    }
}

fn relation_badge(pr: &PullRequest, tip: &str) -> Badge {
    let variant = variant_of(pr, tip);
    let n = pr.number;
    let short = |oid: &str| oid.chars().take(7).collect::<String>();
    let (at, local) = (short(&pr.head_ref_oid), short(tip));
    let (ahead, behind) = pr
        .local_relation
        .as_ref()
        .map_or((0, 0), |r| (r.ahead, r.behind));
    let (label, text) = match variant {
        Variant::Draft => (format!("#{n}"), format!("Draft PR #{n}: {}", pr.title)),
        Variant::Open => (format!("#{n}"), format!("PR #{n}: {}", pr.title)),
        Variant::Merged | Variant::Stranded => {
            (format!("✓#{n}"), "分支内容已全部进入主干。".to_string())
        }
        Variant::Ahead => (
            format!("✓#{n}↑"),
            format!(
                "合并的是 {at}，本地分支已经走到 {local}，\
                 多出 {ahead} 个提交不在这个 PR 里——删分支前先确认。"
            ),
        ),
        Variant::Behind => (
            format!("✓#{n}↓"),
            format!(
                "合并的是 {at}，比本地分支 {local} 新 {behind} 个提交（在别处推上去、本地没拉）。\n\
                 本地分支没有 PR 之外的提交，内容已全部进入主干。"
            ),
        ),
        Variant::Diverged => (
            format!("✓#{n}↑↓"),
            format!(
                "合并的是 {at}，本地分支 {local} 与它分叉：本地多出 {ahead} 个提交不在这个 PR 里，\
                 PR 里另有 {behind} 个提交本地没有——删分支前先确认。"
            ),
        ),
        Variant::Unknown => (
            format!("✓#{n}?"),
            format!(
                "合并的是 {at}，本地分支在 {local}，判断不了两者的先后\
                 （合并点的提交本地没有，或分支在上次读取 PR 之后又动过）。\n\
                 本地可能有不在这个 PR 里的提交——删分支前先确认。"
            ),
        ),
    };
    let tooltip = match variant {
        Variant::Open | Variant::Draft => text,
        _ => format!("已合并的 PR #{n}: {}\n{text}", pr.title),
    };
    Badge {
        variant,
        label,
        tooltip,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use jkk_core::engine::github::LocalRelation;

    const AT: &str = "ac6e785eb547aadf74ff83993fe44b231aaf9b8a";
    const MOVED: &str = "6e6f014513cd3cc520cfa3838228517af47ad3ef";

    pub fn pr(number: u64, head: &str) -> PullRequest {
        PullRequest {
            number,
            head_ref_name: head.to_string(),
            head_ref_oid: "f".repeat(40),
            title: format!("PR {number}"),
            is_draft: false,
            state: "OPEN".to_string(),
            url: String::new(),
            base_ref_name: String::new(),
            merged_at: None,
            is_cross_repository: false,
            merge_commit: None,
            local_relation: None,
        }
    }

    fn merged(number: u64, head: &str, base: &str, hhmm: &str) -> PullRequest {
        PullRequest {
            state: "MERGED".to_string(),
            head_ref_oid: AT.to_string(),
            base_ref_name: base.to_string(),
            merged_at: Some(format!("2026-11-02T{hhmm}:00Z")),
            ..pr(number, head)
        }
    }

    fn related(tip: &str, ahead: usize, behind: usize) -> PullRequest {
        PullRequest {
            local_relation: Some(LocalRelation {
                tip: tip.to_string(),
                ahead,
                behind,
            }),
            ..merged(20, "a", "main", "10:00")
        }
    }

    fn badge(prs: Vec<PullRequest>, branch: &str, tip: &str) -> Badge {
        let name = format!("refs/heads/{branch}");
        PrIndex::new(prs).badge(&name, tip).unwrap_or(Badge {
            variant: Variant::Open,
            label: "没有徽章".into(),
            tooltip: String::new(),
        })
    }

    fn shown(prs: Vec<PullRequest>, branch: &str) -> Option<u64> {
        let name = format!("refs/heads/{branch}");
        PrIndex::new(prs).shown_for(&name).map(|p| p.number)
    }

    #[test]
    fn open_beats_merged_then_the_newest_wins_in_any_order() {
        let done = || merged(50, "x", "main", "10:00");
        assert_eq!(shown(vec![done(), pr(12, "x")], "x"), Some(12));
        assert_eq!(shown(vec![pr(12, "x"), done()], "x"), Some(12));
        assert_eq!(
            shown(vec![pr(10, "x"), pr(42, "x"), pr(31, "x")], "x"),
            Some(42)
        );
        assert_eq!(shown(vec![done()], "x"), Some(50));
    }

    #[test]
    fn closed_blank_and_differently_cased_heads_never_match() {
        let closed = PullRequest {
            state: "CLOSED".into(),
            ..pr(99, "x")
        };
        assert_eq!(shown(vec![closed], "x"), None);
        assert_eq!(shown(vec![pr(1, "X")], "x"), None);
        assert_eq!(shown(vec![pr(1, "  ")], ""), None);
        assert_eq!(shown(vec![pr(7, "feat/a/b")], "feat"), None);
    }

    #[test]
    fn only_local_branches_get_a_badge() {
        let index = PrIndex::new(vec![pr(37, "feat/x"), pr(1, "refs/heads/x")]);
        let of = |name: &str| index.badge(name, AT).map(|b| b.label);
        assert_eq!(of("refs/heads/feat/x").as_deref(), Some("#37"));
        assert_eq!(of("refs/remotes/origin/feat/x"), None);
        assert_eq!(of("refs/tags/feat/x"), None);
        // 前缀只剥一次
        assert_eq!(of("refs/heads/refs/heads/x").as_deref(), Some("#1"));
    }

    #[test]
    fn the_label_tells_whether_the_branch_moved_after_the_merge() {
        let of = |p: PullRequest, tip: &str| {
            let b = badge(vec![p], "a", tip);
            (b.variant, b.label)
        };
        let done = || merged(20, "a", "main", "10:00");
        assert_eq!(
            of(done(), &AT.to_uppercase()),
            (Variant::Merged, "✓#20".into())
        );
        assert_eq!(
            of(related(MOVED, 1, 0), MOVED),
            (Variant::Ahead, "✓#20↑".into())
        );
        assert_eq!(
            of(related(MOVED, 0, 1), MOVED),
            (Variant::Behind, "✓#20↓".into())
        );
        assert_eq!(
            of(related(MOVED, 2, 1), MOVED),
            (Variant::Diverged, "✓#20↑↓".into())
        );
        assert_eq!(of(done(), MOVED), (Variant::Unknown, "✓#20?".into()));
        // 对着旧的分支头算的，不能再信
        assert_eq!(of(related(AT, 0, 1), MOVED).0, Variant::Unknown);
        assert_eq!(of(related(MOVED, 0, 0), MOVED).0, Variant::Unknown);
        let old_gh = PullRequest {
            head_ref_oid: String::new(),
            ..done()
        };
        assert_eq!(of(old_gh, MOVED).0, Variant::Merged);
        let draft = |state: &str| PullRequest {
            state: state.into(),
            is_draft: true,
            head_ref_oid: AT.into(),
            ..pr(20, "a")
        };
        assert_eq!(of(draft("OPEN"), MOVED), (Variant::Draft, "#20".into()));
        assert_eq!(of(draft("MERGED"), AT).0, Variant::Merged);
    }

    #[test]
    fn dangerous_badges_say_check_first_and_name_both_commits() {
        for p in [
            related(MOVED, 3, 0),
            related(MOVED, 3, 1),
            related(AT, 3, 0),
        ] {
            let tip = badge(vec![p], "a", MOVED).tooltip;
            assert!(tip.contains("删分支前先确认"), "{tip}");
            assert!(tip.contains("ac6e785") && tip.contains("6e6f014"), "{tip}");
        }
        let behind = badge(vec![related(MOVED, 0, 1)], "a", MOVED).tooltip;
        assert!(!behind.contains("删分支前先确认"));
    }

    fn child_badge(parents: Vec<PullRequest>) -> Badge {
        let mut prs = parents;
        prs.push(merged(397, "child", "parent", "12:00"));
        badge(prs, "child", AT)
    }

    #[test]
    fn a_stacked_pr_whose_parent_merged_first_is_stranded() {
        let b = child_badge(vec![merged(396, "parent", "main", "10:00")]);
        assert_eq!((b.variant, b.label.as_str()), (Variant::Stranded, "✓#397!"));
        assert!(b.tooltip.contains("没有随 #396 进入 main"));
        assert!(b.tooltip.contains("删分支前先确认"));
    }

    #[test]
    fn a_way_through_any_parent_means_it_went_in() {
        let early = || merged(100, "parent", "release", "10:00");
        let open = pr(200, "parent");
        for parents in [
            vec![merged(396, "parent", "main", "18:00")],
            vec![early(), merged(90, "parent", "main", "18:00")],
            vec![early(), open],
            vec![],
        ] {
            assert_eq!(child_badge(parents).variant, Variant::Merged);
        }
    }

    #[test]
    fn being_stranded_carries_through_a_chain() {
        let chain = |b_at: &str| {
            let prs = vec![
                merged(1, "a", "main", "10:00"),
                merged(2, "b", "a", b_at),
                merged(3, "c", "b", "08:00"),
            ];
            badge(prs, "c", AT)
        };
        let b = chain("12:00");
        assert_eq!(b.variant, Variant::Stranded);
        assert!(b.tooltip.contains("#2") && b.tooltip.contains("没有随 #1 进入 main"));
        assert_eq!(chain("09:00").variant, Variant::Merged);
    }

    #[test]
    fn bad_or_missing_data_never_raises_an_alarm() {
        let parent = |change: fn(&mut PullRequest)| {
            let mut p = merged(396, "parent", "main", "10:00");
            change(&mut p);
            child_badge(vec![p]).variant
        };
        assert_eq!(parent(|p| p.merged_at = None), Variant::Merged);
        assert_eq!(parent(|p| p.merged_at = Some("x".into())), Variant::Merged);
        assert_eq!(parent(|p| p.is_cross_repository = true), Variant::Merged);
        assert_eq!(parent(|p| p.state = "CLOSED".into()), Variant::Merged);
        let same = Some("2026-11-02T12:00:00Z".to_string());
        let mut p = merged(396, "parent", "main", "10:00");
        p.merged_at = same;
        assert_eq!(child_badge(vec![p]).variant, Variant::Merged);
        // 互相指向、指向自己
        let looped = vec![
            merged(1, "a", "b", "12:00"),
            merged(2, "b", "a", "11:00"),
            merged(3, "s", "s", "11:00"),
        ];
        assert_eq!(badge(looped.clone(), "b", AT).variant, Variant::Merged);
        assert_eq!(badge(looped, "s", AT).variant, Variant::Merged);
    }

    #[test]
    fn stranded_still_mentions_commits_outside_the_pr() {
        let mut child = related(MOVED, 3, 0);
        child.base_ref_name = "parent".into();
        child.merged_at = Some("2026-11-02T12:00:00Z".into());
        let b = badge(
            vec![merged(396, "parent", "main", "10:00"), child],
            "a",
            MOVED,
        );
        assert_eq!(b.variant, Variant::Stranded);
        assert!(b.tooltip.contains("3 个提交不在这个 PR 里"));
    }
}
