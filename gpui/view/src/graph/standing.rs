//! 图上的 SVN revision，当前分支有没有。

use std::collections::{BTreeSet, HashMap, HashSet};

use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::svn_sync::{SyncStatus, SyncVerdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// 当前分支已经有了，或者说不准
    Here,
    /// 已经在基线上，或已经更新到磁盘上，当前分支还没有：点「跟进」
    ToFollow,
    /// 只在服务器上：点「SVN 更新」
    ToUpdate,
}

/// 一条基线收到了哪些 revision。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reach {
    floor: u64,
    /// 混合基线里单列的、比 floor 新的那些
    newer: BTreeSet<u64>,
}

impl Reach {
    fn has(&self, rev: u64) -> bool {
        rev <= self.floor || self.newer.contains(&rev)
    }
}

/// 当前分支和 `svn/base` 各自收到哪里。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaches {
    branch: Reach,
    base: Reach,
}

impl Reaches {
    /// `commits` 是接合之前的，新的在前。`newer`：读一条混合基线单列的 revision。
    /// 分支不是从基线长出来的就没有答案。
    pub fn find(
        commits: &[CommitNode],
        head: &str,
        base: &str,
        newer: &dyn Fn(&str) -> BTreeSet<u64>,
    ) -> Option<Self> {
        let by_id: HashMap<&str, &CommitNode> =
            commits.iter().map(|c| (c.id.as_str(), c)).collect();
        let reach = |tip: &str| {
            let c = nearest_baseline(commits, &by_id, tip)?;
            let newer = match c.baseline_floor {
                Some(_) => newer(&c.id),
                None => BTreeSet::new(),
            };
            let floor = c.baseline_rev.or(c.baseline_floor)?;
            Some(Reach { floor, newer })
        };
        Some(Reaches {
            branch: reach(head)?,
            base: reach(base)?,
        })
    }

    /// `status`：上次核对的结论，知道工作副本实际更新到哪。没有时不说「未更新」。
    pub fn of(&self, rev: u64, status: Option<&SyncStatus>) -> Standing {
        if self.branch.has(rev) {
            return Standing::Here;
        }
        if self.base.has(rev) {
            return Standing::ToFollow;
        }
        let Some(status) = status else {
            return Standing::Here;
        };
        let on_disk = status.node_revs.contains(&rev)
            || status.node_revs.first().is_some_and(|low| rev <= *low);
        match (&status.verdict, on_disk) {
            (SyncVerdict::ExternallyAdvanced { .. }, true) => Standing::ToFollow,
            // 更新过了，但没碰到 git 管的文件，所以没有新基线
            (SyncVerdict::InSync, true) => Standing::Here,
            (SyncVerdict::InSync | SyncVerdict::ExternallyAdvanced { .. }, false) => {
                Standing::ToUpdate
            }
            // 工作副本被占着、退回了旧版本：说不准就不说
            _ => Standing::Here,
        }
    }
}

/// 从 `tip` 往回走，最近的那条基线。`commits` 里子在父之前，第一个走得到的就是。
fn nearest_baseline<'a>(
    commits: &'a [CommitNode],
    by_id: &HashMap<&str, &'a CommitNode>,
    tip: &str,
) -> Option<&'a CommitNode> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut todo = vec![by_id.get(tip)?.id.as_str()];
    let mut found: HashSet<&str> = HashSet::new();
    while let Some(id) = todo.pop() {
        let Some(c) = by_id.get(id).filter(|_| seen.insert(id)) else {
            continue;
        };
        if c.baseline_rev.or(c.baseline_floor).is_some() {
            found.insert(id);
        } else {
            todo.extend(c.parents.iter().map(String::as_str));
        }
    }
    commits.iter().find(|c| found.contains(c.id.as_str()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

    use super::*;
    use crate::graph::workdir::pseudo_commit;
    use jkk_core::engine::svn_sync::BaseMapSummary;

    fn base(id: &str, parents: &[&str], rev: u64) -> CommitNode {
        CommitNode {
            baseline_rev: Some(rev),
            ..pseudo_commit(id, parents)
        }
    }

    fn mixed(id: &str, parents: &[&str], floor: u64) -> CommitNode {
        CommitNode {
            baseline_floor: Some(floor),
            ..pseudo_commit(id, parents)
        }
    }

    fn status(verdict: SyncVerdict, node_revs: &[u64]) -> SyncStatus {
        SyncStatus {
            baseline_rev: 3,
            node_revs: node_revs.to_vec(),
            verdict,
            base: BaseMapSummary {
                floor: 3,
                newer: 0,
                gone: 0,
            },
            head_behind_base: false,
            behind_paths: Vec::new(),
        }
    }

    fn advanced() -> SyncVerdict {
        SyncVerdict::ExternallyAdvanced {
            changed: Vec::new(),
            added: Vec::new(),
            removed: vec!["Code/A.cs".into()],
        }
    }

    /// work 从 r2 长出来，基线已经到 r3。
    fn behind() -> Reaches {
        let commits = [
            base("B3", &["B2"], 3),
            pseudo_commit("work", &["B2"]),
            base("B2", &[], 2),
        ];
        Reaches::find(&commits, "work", "B3", &|_| BTreeSet::new()).unwrap()
    }

    #[test]
    fn a_branch_left_behind_misses_what_the_baseline_has() {
        let r = behind();
        let s = status(SyncVerdict::InSync, &[3]);
        let of = |rev| r.of(rev, Some(&s));
        assert_eq!(of(2), Standing::Here);
        assert_eq!(of(3), Standing::ToFollow);
        assert_eq!(of(4), Standing::ToUpdate);
        // 还没核对过：基线的事说得准，服务器的不说
        assert_eq!(r.of(3, None), Standing::ToFollow);
        assert_eq!(r.of(4, None), Standing::Here);
    }

    #[test]
    fn updated_outside_is_waiting_to_be_followed_not_to_be_updated() {
        let s = status(advanced(), &[4]);
        assert_eq!(behind().of(4, Some(&s)), Standing::ToFollow);
        assert_eq!(behind().of(5, Some(&s)), Standing::ToUpdate);
        // 更新到了，只是没碰 git 管的文件
        let s = status(SyncVerdict::InSync, &[4]);
        assert_eq!(behind().of(4, Some(&s)), Standing::Here);
    }

    #[test]
    fn my_own_newer_files_do_not_count_as_missing() {
        // 在 TortoiseSVN 里提交了 r5，其余文件还在 r3；r4 是同事的
        let commits = [
            pseudo_commit("work", &["M"]),
            mixed("M", &["B2"], 3),
            base("B2", &[], 2),
        ];
        let r = Reaches::find(&commits, "work", "M", &|id| {
            assert_eq!(id, "M");
            BTreeSet::from([5])
        })
        .unwrap();
        let s = status(SyncVerdict::InSync, &[3, 5]);
        assert_eq!(r.of(5, Some(&s)), Standing::Here);
        assert_eq!(r.of(4, Some(&s)), Standing::ToUpdate);
    }

    #[test]
    fn nothing_is_claimed_when_unsure() {
        let s = status(SyncVerdict::WcLocked { dirs: Vec::new() }, &[3]);
        assert_eq!(behind().of(9, Some(&s)), Standing::Here);
        let commits = [base("B2", &[], 2), pseudo_commit("lone", &[])];
        let none = Reaches::find(&commits, "lone", "B2", &|_| BTreeSet::new());
        assert_eq!(none, None);
    }
}
