//! 选中的分支合到了主干的哪个提交。移植自 `src/engine/mergeTarget.ts`，
//! 测试对应 `tests/vitest/mergeTarget.test.ts`。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::github::PullRequest;
use jkk_core::engine::refs::RefPointer;

use super::ref_pills::short_ref_name;
use super::GraphCommit;
use crate::refs::prs::{merged_time, PrIndex};

/// 选中的分支头是由主干上的哪个提交合进来的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeTarget {
    /// 主干上那个提交在图的第几行
    pub row: usize,
    /// 选中提交上的分支短名，同一提交可能挂着好几个
    pub branches: Vec<String>,
    /// 合进的主干，`master` 或 `main`
    pub trunk: &'static str,
    /// 靠哪个 PR 认出来的；光看提交关系就够时为 None
    pub pr: Option<u64>,
}

impl MergeTarget {
    pub fn tooltip(&self) -> String {
        let via = self.pr.map_or(String::new(), |n| format!("（PR #{n}）"));
        let branches = self.branches.join("、");
        format!("{branches} 在这个提交合进了 {}{via}", self.trunk)
    }
}

/// 远程的主干也看：在 GitHub 上合完、本地还没 pull 时，合并提交只在 origin 上。
fn trunk_name(name: &str) -> Option<&'static str> {
    let short = name
        .strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/origin/"))?;
    ["master", "main"].into_iter().find(|t| *t == short)
}

/// 找的过程里要用的东西。提交都按行号认。
struct Finder<'a, C> {
    commits: &'a [C],
    /// 主干第一父链上的行 → 主干名
    trunk: HashMap<usize, &'static str>,
    row_of: HashMap<&'a str, usize>,
    prs: &'a PrIndex,
    seen: HashSet<u64>,
}

/// 落在主干的哪一行、靠哪个 PR。
type Landed = (usize, Option<u64>);

/// 候选可能不止一个：develop 先后几次合进主干，或 squash 之后骑在它上面的分支又普通 merge 进来。
/// 真正带它进主干的是最早的，即行号最大的；同一行时留后来的，好带上 PR 编号。
fn earlier(a: Option<Landed>, b: Option<Landed>) -> Option<Landed> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b.0 >= a.0 { b } else { a }),
        (a, b) => a.or(b),
    }
}

impl<C: GraphCommit> Finder<'_, C> {
    /// 主干上最早包含这一行的提交；没进主干时为 None。
    ///
    /// 提交按子在前、父在后排，从它往上找，第一个落在主干上的后代就是带它进来的那个。
    fn first_on_trunk(&self, row: usize) -> Option<usize> {
        if self.trunk.contains_key(&row) {
            return Some(row);
        }
        let mut containing = HashSet::from([self.commits.get(row)?.id()]);
        for (ix, c) in self.commits.iter().enumerate().take(row).rev() {
            if !c.parents().iter().any(|p| containing.contains(p.as_str())) {
                continue;
            }
            if self.trunk.contains_key(&ix) {
                return Some(ix);
            }
            containing.insert(c.id());
        }
        None
    }

    fn follow(&mut self, pr: &PullRequest) -> Option<Landed> {
        if !self.seen.insert(pr.number) {
            return None;
        }
        let oid = pr.merge_commit.as_ref().map(|m| m.oid.as_str());
        let row = oid.and_then(|oid| self.row_of.get(oid).copied());
        if let Some(landed) = row.and_then(|row| self.first_on_trunk(row)) {
            return Some((landed, Some(pr.number)));
        }
        // 父 PR 要在它之后合并，才带得走它的改动；时间缺失或分不出先后就不猜
        let mine = merged_time(pr)?;
        let prs = self.prs;
        let mut found = None;
        for parent in prs.from_branch(&pr.base_ref_name) {
            let later = merged_time(parent).is_some_and(|t| t > mine);
            if parent.state == "MERGED" && later {
                found = earlier(found, self.follow(parent));
            }
        }
        found
    }
}

/// 这个提交的内容是否全在 PR 里：就是合并时的 head，或本地落后于它。
fn fully_merged_by(pr: &PullRequest, tip: &str) -> bool {
    if pr.state != "MERGED" {
        return false;
    }
    // 领先落后是读 PR 列表那一刻算的，分支动过就不能再用（同 prs.rs 的 `variant_of`）
    pr.head_ref_oid.eq_ignore_ascii_case(tip)
        || pr
            .local_relation
            .as_ref()
            .is_some_and(|r| r.tip.eq_ignore_ascii_case(tip) && r.ahead == 0)
}

/// 选中的提交是分支头、且这条分支已经合进 master / main 时，给出主干上对应的那个提交。
///
/// 两条路都查，取主干上最早的那个。提交关系管普通 merge；squash / rebase 合并产生的是全新的提交，
/// 和分支没有父子关系，只能靠 PR 的 `merge_commit`。叠 PR 先合进父分支，要顺着父 PR 找到主干。
///
/// 分支头本来就在主干上（刚切出来、快进合并）时返回 None：没有另外的合并提交可指。
/// 合并后又有新提交的分支也返回 None：标出来会让人以为整条分支都进去了。
/// 没有 PR 记录的 squash 合并认不出来。
pub fn find_merge_target<C: GraphCommit>(
    commits: &[C],
    refs: &[RefPointer],
    prs: &PrIndex,
    selected: &str,
) -> Option<MergeTarget> {
    let branches: Vec<String> = refs
        .iter()
        .filter(|r| r.hash == selected && (r.kind == "branch" || r.kind == "remote"))
        .map(|r| short_ref_name(&r.name).to_string())
        .collect();
    if branches.is_empty() {
        return None;
    }
    let row_of: HashMap<&str, usize> = commits
        .iter()
        .enumerate()
        .map(|(ix, c)| (c.id(), ix))
        .collect();
    let row = *row_of.get(selected)?;

    let mut trunk = HashMap::new();
    for r in refs {
        let Some(name) = trunk_name(&r.name) else {
            continue;
        };
        let mut at = row_of.get(r.hash.as_str()).copied();
        while let Some(ix) = at.filter(|ix| !trunk.contains_key(ix)) {
            trunk.insert(ix, name);
            let parent = commits.get(ix).and_then(|c| c.parents().first());
            at = parent.and_then(|p| row_of.get(p.as_str()).copied());
        }
    }
    if trunk.contains_key(&row) {
        return None;
    }

    let mut finder = Finder {
        commits,
        trunk,
        row_of,
        prs,
        seen: HashSet::new(),
    };
    let mut best = finder.first_on_trunk(row).map(|ix| (ix, None));
    for pr in prs.all() {
        if fully_merged_by(pr, selected) {
            best = earlier(best, finder.follow(pr));
        }
    }
    let (row, pr) = best?;
    Some(MergeTarget {
        row,
        branches,
        trunk: finder.trunk.get(&row)?,
        pr,
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{node, r, Node};
    use super::*;
    use crate::refs::prs::tests::pr;
    use jkk_core::engine::github::{LocalRelation, MergeCommit};

    fn master(hash: &str) -> RefPointer {
        r("refs/heads/master", hash, "branch")
    }

    fn feat(hash: &str) -> RefPointer {
        r("refs/heads/feat/x", hash, "branch")
    }

    fn into(oid: &str) -> Option<MergeCommit> {
        Some(MergeCommit { oid: oid.into() })
    }

    /// `hhmm`：几点合并的。
    fn merged(
        number: u64,
        head: &str,
        tip: &str,
        base: &str,
        oid: &str,
        hhmm: &str,
    ) -> PullRequest {
        PullRequest {
            state: "MERGED".into(),
            head_ref_oid: tip.into(),
            base_ref_name: base.into(),
            merged_at: Some(format!("2026-12-01T{hhmm}:00Z")),
            merge_commit: into(oid),
            ..pr(number, head)
        }
    }

    /// feat/x 停在 f2，squash 成 m2 进了 master。
    fn simple() -> PullRequest {
        merged(7, "feat/x", "f2", "master", "m2", "10:00")
    }

    /// 找到的提交和 PR。
    fn find(
        commits: &[Node],
        refs: &[RefPointer],
        prs: Vec<PullRequest>,
        selected: &str,
    ) -> Option<(String, Option<u64>)> {
        let found = find_merge_target(commits, refs, &PrIndex::new(prs), selected)?;
        Some((commits[found.row].id.clone(), found.pr))
    }

    fn at(id: &str, pr: Option<u64>) -> Option<(String, Option<u64>)> {
        Some((id.to_string(), pr))
    }

    fn plain() -> Vec<Node> {
        vec![
            node("m3", &["mg"]),
            node("mg", &["m1", "f2"]),
            node("f2", &["f1"]),
            node("f1", &["m1"]),
            node("m1", &[]),
        ]
    }

    /// m2 是新提交，和 f1、f2 没有父子关系。
    fn squashed() -> Vec<Node> {
        vec![
            node("m3", &["m2"]),
            node("m2", &["m1"]),
            node("f2", &["f1"]),
            node("f1", &["m1"]),
            node("m1", &[]),
        ]
    }

    #[test]
    fn a_plain_merge_points_at_the_merge_commit_not_the_newest_one() {
        let refs = [master("m3"), feat("f2")];
        let found = find_merge_target(&plain(), &refs, &PrIndex::default(), "f2");
        let found = found.expect("合进去了");
        assert_eq!((found.row, found.trunk, found.pr), (1, "master", None));
        assert_eq!(found.branches, ["feat/x"]);
        assert_eq!(found.tooltip(), "feat/x 在这个提交合进了 master");
    }

    #[test]
    fn main_and_remote_branches_count_too() {
        let refs = [r("refs/heads/main", "m3", "branch"), feat("f2")];
        let found = find_merge_target(&plain(), &refs, &PrIndex::default(), "f2");
        assert_eq!(found.map(|f| f.trunk), Some("main"));
        // 本地主干还没 pull
        let refs = [
            master("m1"),
            r("refs/remotes/origin/master", "m3", "remote"),
            feat("f2"),
        ];
        assert_eq!(find(&plain(), &refs, vec![], "f2"), at("mg", None));
        // 只剩远程分支
        let refs = [
            master("m3"),
            r("refs/remotes/origin/feat/x", "f2", "remote"),
        ];
        let found = find_merge_target(&plain(), &refs, &PrIndex::default(), "f2");
        assert_eq!(
            found.map(|f| f.branches),
            Some(vec!["origin/feat/x".into()])
        );
    }

    #[test]
    fn going_in_through_another_branch_points_at_the_trunk() {
        let commits = [
            node("mg", &["m1", "d2"]),
            node("d2", &["d1", "f1"]),
            node("f1", &["m1"]),
            node("d1", &["m1"]),
            node("m1", &[]),
        ];
        let refs = [master("mg"), feat("f1")];
        assert_eq!(find(&commits, &refs, vec![], "f1"), at("mg", None));
    }

    #[test]
    fn a_squash_merge_is_known_from_the_pr() {
        let refs = [master("m3"), feat("f2")];
        assert_eq!(
            find(&squashed(), &refs, vec![simple()], "f2"),
            at("m2", Some(7))
        );
        // 本地落后于合并点：内容全在 PR 里
        let behind = |tip: &str, ahead| PullRequest {
            head_ref_oid: "elsewhere".into(),
            local_relation: Some(LocalRelation {
                tip: tip.into(),
                ahead,
                behind: 1,
            }),
            ..simple()
        };
        let one = |pr| find(&squashed(), &refs, vec![pr], "f2");
        assert_eq!(one(behind("f2", 0)), at("m2", Some(7)));
        // 合并后又有新提交；结论是对着旧 tip 算的
        assert_eq!(one(behind("f2", 1)), None);
        assert_eq!(one(behind("old", 0)), None);
    }

    #[test]
    fn without_a_usable_pr_a_squash_merge_is_unknown() {
        let refs = [master("m3"), feat("f2")];
        assert_eq!(find(&squashed(), &refs, vec![], "f2"), None);
        let with = |change: fn(&mut PullRequest)| {
            let mut pr = simple();
            change(&mut pr);
            find(&squashed(), &refs, vec![pr], "f2")
        };
        assert_eq!(with(|p| p.state = "OPEN".into()), None);
        assert_eq!(with(|p| p.merge_commit = None), None);
        // 合并提交还没 fetch 到本地
        assert_eq!(with(|p| p.merge_commit = into("zz")), None);
    }

    /// f2 squash 成 p2 进了父分支，父分支再 squash 成 m2 进主干。
    #[test]
    fn a_stacked_pr_follows_its_parent() {
        let commits = [
            node("m2", &["m1"]),
            node("p2", &["p1"]),
            node("f2", &["f1"]),
            node("f1", &["p1"]),
            node("p1", &["m1"]),
            node("m1", &[]),
        ];
        let refs = [master("m2"), feat("f2")];
        let with_parent = |hhmm| {
            let child = merged(8, "feat/x", "f2", "parent", "p2", "10:00");
            let parent = merged(7, "parent", "p2", "master", "m2", hhmm);
            find(&commits, &refs, vec![child, parent], "f2")
        };
        assert_eq!(with_parent("11:00"), at("m2", Some(7)));
        // 父 PR 更早就合并了：改动没进主干
        assert_eq!(with_parent("09:00"), None);
        // 互相指向的坏数据不会死循环
        let a = merged(1, "feat/x", "f2", "b", "zz", "10:00");
        let b = merged(2, "b", "q", "feat/x", "zz", "11:00");
        assert_eq!(find(&commits, &refs, vec![a, b], "f2"), None);
    }

    #[test]
    fn a_pr_into_develop_points_at_the_merge_of_develop() {
        let commits = [
            node("mg", &["m1", "d2"]),
            node("d2", &["d1"]),
            node("d1", &["m1"]),
            node("f2", &["m1"]),
            node("m1", &[]),
        ];
        let refs = [master("mg"), feat("f2")];
        let pr = merged(9, "feat/x", "f2", "develop", "d2", "10:00");
        assert_eq!(find(&commits, &refs, vec![pr], "f2"), at("mg", Some(9)));
    }

    #[test]
    fn nothing_to_point_at() {
        let refs = [master("m3"), feat("f2")];
        let prs = || vec![simple()];
        assert_eq!(find(&squashed(), &refs, prs(), "nope"), None);
        assert_eq!(find(&[], &[], vec![], "f2"), None);
        // 不是分支头
        assert_eq!(find(&squashed(), &refs, prs(), "f1"), None);
        let tagged = [master("m3"), r("refs/tags/v1", "f2", "tag")];
        assert_eq!(find(&squashed(), &tagged, prs(), "f2"), None);
        // 就在主干上
        assert_eq!(find(&squashed(), &refs, vec![], "m3"), None);
        let fresh = [master("m3"), feat("m1")];
        assert_eq!(find(&squashed(), &fresh, vec![], "m1"), None);
        // 没有 master / main
        let dev = [r("refs/heads/dev", "m3", "branch"), feat("f2")];
        assert_eq!(find(&squashed(), &dev, prs(), "f2"), None);
    }

    #[test]
    fn the_earliest_of_several_wins_whatever_the_order() {
        let commits = [
            node("m9", &["m2"]),
            node("m2", &["m1"]),
            node("d1", &["m1"]),
            node("f2", &["m1"]),
            node("m1", &[]),
        ];
        let refs = [master("m9"), feat("f2")];
        let child = || merged(5, "feat/x", "f2", "develop", "d1", "10:00");
        let first = || merged(10, "develop", "d1", "master", "m2", "11:00");
        let second = || merged(20, "develop", "d1", "master", "m9", "12:00");
        for prs in [
            vec![second(), first(), child()],
            vec![first(), second(), child()],
        ] {
            assert_eq!(find(&commits, &refs, prs, "f2"), at("m2", Some(10)));
        }
        // squash 之后，骑在它上面的分支又普通 merge 进来：仍指向自己的 squash 提交
        let commits = [
            node("m5", &["m2", "g1"]),
            node("g1", &["f2"]),
            node("m2", &["m1"]),
            node("f2", &["m1"]),
            node("m1", &[]),
        ];
        let refs = [master("m5"), feat("f2")];
        assert_eq!(
            find(&commits, &refs, vec![simple()], "f2"),
            at("m2", Some(7))
        );
        // 普通 merge 的 PR：两条路指向同一个提交，带上编号
        let commits = [
            node("mg", &["m1", "f2"]),
            node("f2", &["m1"]),
            node("m1", &[]),
        ];
        let refs = [master("mg"), feat("f2")];
        let pr = merged(7, "feat/x", "f2", "master", "mg", "10:00");
        assert_eq!(find(&commits, &refs, vec![pr], "f2"), at("mg", Some(7)));
    }
}
