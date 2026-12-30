//! 图上的 SVN revision，当前分支有没有。

use std::collections::{HashMap, HashSet};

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

/// 一条基线收到了哪些 revision：到 `floor` 为止都有，比 `top` 新的都没有。
/// 中间的说不准：基线只记文件停在哪个 revision，不记哪几个 revision 改过它。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reach {
    floor: u64,
    top: u64,
}

/// 整个工作副本里最旧和最新的 revision，git 不管的文件和目录也算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnDisk {
    pub low: u64,
    pub high: u64,
}

impl OnDisk {
    /// 读 `svnversion` 的输出，如 `5`、`3:7MS`。未提交的目录之类认不出，给 None。
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_end_matches(['M', 'S', 'P']);
        let (low, high) = text.split_once(':').unwrap_or((text, text));
        Some(OnDisk {
            low: low.parse().ok()?,
            high: high.parse().ok()?,
        })
    }

    /// 嵌套着几个工作副本时合起来看。
    pub fn and(self, other: Self) -> Self {
        OnDisk {
            low: self.low.min(other.low),
            high: self.high.max(other.high),
        }
    }
}

/// 当前分支和 `svn/base` 各自收到哪里。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaches {
    branch: Reach,
    base: Reach,
}

impl Reaches {
    /// `commits` 是接合之前的，新的在前。`top`：一条混合基线里记的最新 revision。
    /// 分支不是从基线长出来的、混合基线读不出来，就没有答案。
    pub fn find(
        commits: &[CommitNode],
        head: &str,
        base: &str,
        top: &dyn Fn(&str) -> Option<u64>,
    ) -> Option<Self> {
        let by_id: HashMap<&str, &CommitNode> =
            commits.iter().map(|c| (c.id.as_str(), c)).collect();
        let reach = |tip: &str| {
            let c = nearest_baseline(commits, &by_id, tip)?;
            let floor = c.baseline_rev.or(c.baseline_floor)?;
            let top = match c.baseline_floor {
                Some(_) => top(&c.id)?.max(floor),
                None => floor,
            };
            Some(Reach { floor, top })
        };
        Some(Reaches {
            branch: reach(head)?,
            base: reach(base)?,
        })
    }

    /// `status`、`disk`：上次核对的结论，和那时工作副本更新到哪。`status` 没有时只说基线的事，
    /// `disk` 没有时不说「未更新」。
    pub fn of(&self, rev: u64, status: Option<&SyncStatus>, disk: Option<OnDisk>) -> Standing {
        if rev <= self.branch.floor {
            return Standing::Here;
        }
        let verdict = status.map(|s| &s.verdict);
        // 核对点了名的最准，要在混合基线的「说不准」之前看
        if let Some(SyncVerdict::ExternallyAdvanced { changed, added, .. }) = verdict {
            if changed.iter().chain(added).any(|c| c.rev == rev) {
                return Standing::ToFollow;
            }
        }
        if rev <= self.branch.top {
            return Standing::Here;
        }
        if rev <= self.base.floor {
            return Standing::ToFollow;
        }
        let (Some(verdict), Some(disk)) = (verdict, disk) else {
            return Standing::Here;
        };
        let beyond = rev > disk.high && rev > self.base.top;
        match verdict {
            SyncVerdict::ExternallyAdvanced { removed, .. } => {
                if rev <= disk.low {
                    Standing::ToFollow
                } else if beyond && removed.is_empty() {
                    Standing::ToUpdate
                } else {
                    // 自己提交的删除在工作副本里不留 revision，看着像还在服务器上
                    Standing::Here
                }
            }
            SyncVerdict::InSync if beyond => Standing::ToUpdate,
            // 更新过但没碰 git 管的文件；或工作副本被占着、退回了旧版本，说不准就不说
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
    use jkk_core::engine::svn_sync::{BaseMapSummary, ExternalChange};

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

    fn advanced(changed: &[u64], removed: &[&str]) -> SyncVerdict {
        let changed = changed.iter().map(|&rev| ExternalChange {
            path: "Code/A.cs".into(),
            rev,
            author: None,
        });
        SyncVerdict::ExternallyAdvanced {
            changed: changed.collect(),
            added: Vec::new(),
            removed: removed.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn disk(low: u64, high: u64) -> Option<OnDisk> {
        Some(OnDisk { low, high })
    }

    /// work 从 r2 长出来，基线已经到 r3。
    fn behind() -> Reaches {
        let commits = [
            base("B3", &["B2"], 3),
            pseudo_commit("work", &["B2"]),
            base("B2", &[], 2),
        ];
        Reaches::find(&commits, "work", "B3", &|_| None).unwrap()
    }

    /// work 就在一条混合基线上，它记的最新 revision 是 `top`。
    fn on_mixed(top: u64) -> Reaches {
        let commits = [
            pseudo_commit("work", &["M"]),
            mixed("M", &["B2"], 3),
            base("B2", &[], 2),
        ];
        Reaches::find(&commits, "work", "M", &|id| {
            assert_eq!(id, "M");
            Some(top)
        })
        .unwrap()
    }

    #[test]
    fn a_branch_left_behind_misses_what_the_baseline_has() {
        let r = behind();
        let s = status(SyncVerdict::InSync, &[3]);
        let of = |rev| r.of(rev, Some(&s), disk(3, 3));
        assert_eq!(of(2), Standing::Here);
        assert_eq!(of(3), Standing::ToFollow);
        assert_eq!(of(4), Standing::ToUpdate);
        // 还没核对过：基线的事说得准，服务器的不说
        assert_eq!(r.of(3, None, None), Standing::ToFollow);
        assert_eq!(r.of(4, None, None), Standing::Here);
        assert_eq!(r.of(4, Some(&s), None), Standing::Here);
    }

    #[test]
    fn updated_outside_is_waiting_to_be_followed_not_to_be_updated() {
        let s = status(advanced(&[5], &[]), &[5]);
        let of = |rev| behind().of(rev, Some(&s), disk(5, 5));
        // r4 改过的文件又被 r5 改了，核对结果里只剩 r5
        assert_eq!(of(4), Standing::ToFollow);
        assert_eq!(of(5), Standing::ToFollow);
        assert_eq!(of(6), Standing::ToUpdate);
        // 更新到了，只是没碰 git 管的文件
        let s = status(SyncVerdict::InSync, &[4]);
        assert_eq!(behind().of(4, Some(&s), disk(4, 4)), Standing::Here);
    }

    #[test]
    fn revisions_inside_a_mixed_baseline_are_not_called_missing() {
        // 同一个文件自己先后提交了 r5、r8，基线只记得它停在 r8
        let s = status(SyncVerdict::InSync, &[3, 8]);
        let of = |rev| on_mixed(8).of(rev, Some(&s), disk(3, 8));
        assert_eq!(of(5), Standing::Here);
        assert_eq!(of(8), Standing::Here);
        assert_eq!(of(9), Standing::ToUpdate);
    }

    #[test]
    fn my_own_commit_of_files_git_ignores_is_not_on_the_server_only() {
        // 只提交了美术文件：git 管的都停在 r3，工作副本里有到 r4 的
        let s = status(SyncVerdict::InSync, &[3]);
        assert_eq!(behind().of(4, Some(&s), disk(3, 4)), Standing::Here);
        assert_eq!(behind().of(5, Some(&s), disk(3, 4)), Standing::ToUpdate);
    }

    #[test]
    fn my_own_deletion_is_not_on_the_server_only() {
        // 提交了删除，还没跟进：工作副本里没有 r4 的痕迹
        let s = status(advanced(&[], &["Code/A.cs"]), &[3]);
        assert_eq!(behind().of(4, Some(&s), disk(3, 3)), Standing::Here);
        // 跟进之后基线记着它
        let s = status(SyncVerdict::InSync, &[3]);
        assert_eq!(on_mixed(4).of(4, Some(&s), disk(3, 3)), Standing::Here);
    }

    #[test]
    fn a_file_nobody_updated_is_not_waiting_to_be_followed() {
        // 同事在 r4 加了文件，自己没更新就提交了 r5：目录还停在 r3
        let s = status(advanced(&[5], &[]), &[5]);
        let of = |rev| behind().of(rev, Some(&s), disk(3, 5));
        assert_eq!(of(4), Standing::Here);
        assert_eq!(of(5), Standing::ToFollow);
    }

    #[test]
    fn what_the_check_names_is_waiting_to_be_followed_whatever_else_is_unknown() {
        let s = status(advanced(&[5], &[]), &[5, 8]);
        // 自己先提交了 r8，后来才更新到同事的 r5
        assert_eq!(on_mixed(8).of(5, Some(&s), disk(8, 8)), Standing::ToFollow);
        // 不知道工作副本更新到哪
        assert_eq!(behind().of(5, Some(&s), None), Standing::ToFollow);
        assert_eq!(behind().of(9, Some(&s), None), Standing::Here);
    }

    #[test]
    fn nothing_is_claimed_when_unsure() {
        let s = status(SyncVerdict::WcLocked { dirs: Vec::new() }, &[3]);
        assert_eq!(behind().of(9, Some(&s), disk(3, 3)), Standing::Here);
        let commits = [
            mixed("M", &["B2"], 3),
            base("B2", &[], 2),
            pseudo_commit("lone", &[]),
        ];
        let find = |head| Reaches::find(&commits, head, "B2", &|_| None);
        assert_eq!(find("lone"), None);
        // 混合基线的记账读不出来
        assert_eq!(find("M"), None);
    }

    #[test]
    fn svnversion_output_is_read_and_combined() {
        assert_eq!(OnDisk::parse("5\n"), disk(5, 5));
        assert_eq!(OnDisk::parse("3:7MS"), disk(3, 7));
        for bad in ["", "exported", "Unversioned directory", "3:"] {
            assert_eq!(OnDisk::parse(bad), None, "{bad}");
        }
        let both = OnDisk { low: 3, high: 7 }.and(OnDisk { low: 5, high: 9 });
        assert_eq!(Some(both), disk(3, 9));
    }
}
