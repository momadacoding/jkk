//! Pass 1：把每个提交划归一条「分支线」（owner）。移植自 `src/engine/owners.ts`。
//!
//! 设计取舍的来龙去脉写在 TS 原文件的注释里，这里只保留理解代码必需的部分；
//! 两边的行为必须一致，测试与 `tests/vitest/owners.test.ts` 一一对应。

use super::GraphCommit;
use jkk_core::engine::refs::RefPointer;
use std::collections::{HashMap, HashSet};

/// 工作区伪行的 id。它不是真提交，不参与归属与装箱。
pub const WORKDIR_ID: &str = "__workdir__";

/// 一条分支线：一个 tip 加上它沿第一父链独占的提交。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerInfo {
    /// 认领顺序。0 号是主干（SVN 链，否则 master/main），固定占 lane 0。
    pub index: usize,
    /// 这条线占的行区间（闭区间）。是「线的跨度」，不只是自有提交的跨度，见 `compute_owners`。
    pub min_row: usize,
    pub max_row: usize,
}

#[derive(Debug, Clone, Default)]
pub struct OwnerAssignment {
    /// commit id → owner index
    pub owner_of: HashMap<String, usize>,
    pub owners: Vec<OwnerInfo>,
}

const MAIN_LOCAL: [&str; 2] = ["refs/heads/master", "refs/heads/main"];
const MAIN_REMOTE: [&str; 2] = ["refs/remotes/origin/master", "refs/remotes/origin/main"];

fn row_index<C: GraphCommit>(commits: &[C]) -> HashMap<&str, usize> {
    commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id(), i))
        .collect()
}

/// 不是任何提交的父——图里没有子节点的悬空 tip。按行序返回。
fn childless<C: GraphCommit>(commits: &[C]) -> Vec<String> {
    let has_child: HashSet<&str> = commits
        .iter()
        .flat_map(|c| c.parents().iter().map(String::as_str))
        .collect();
    commits
        .iter()
        .filter(|c| !has_child.contains(c.id()))
        .map(|c| c.id().to_string())
        .collect()
}

/// 按固定优先级挑出所有分支线的起点。
///
/// 顺序只依赖提交拓扑与 refs，**不依赖 HEAD**：否则 checkout 换个分支整张图的车道就会重排。
/// 后端会额外给一条 kind = "head" 的记录，这里必须跳过。
pub fn collect_tips<C: GraphCommit>(commits: &[C], refs: &[RefPointer]) -> Vec<String> {
    let row_of = row_index(commits);

    // 指向图外提交的 ref（历史被截断）认领不了，先滤掉
    let named: Vec<&RefPointer> = refs
        .iter()
        .filter(|r| r.kind != "head" && row_of.contains_key(r.hash.as_str()))
        .collect();
    let by_row = |list: &[&RefPointer]| -> Vec<String> {
        let mut sorted: Vec<&RefPointer> = list.to_vec();
        // 稳定排序，同一行上的 ref 保持输入顺序（与 JS 的 Array.sort 一致）
        sorted.sort_by_key(|r| row_of.get(r.hash.as_str()).copied().unwrap_or(usize::MAX));
        sorted.into_iter().map(|r| r.hash.clone()).collect()
    };

    let local: Vec<&RefPointer> = named
        .iter()
        .copied()
        .filter(|r| r.kind == "branch")
        .collect();
    let main_local: Vec<&RefPointer> = local
        .iter()
        .copied()
        .filter(|r| MAIN_LOCAL.contains(&r.name.as_str()))
        .collect();
    let main_remote: Vec<&RefPointer> = named
        .iter()
        .copied()
        .filter(|r| MAIN_REMOTE.contains(&r.name.as_str()))
        .collect();

    // 有子以它为第一父的提交不独立成线：那个子的线沿第一父链下来必然经过它
    let has_first_parent_child: HashSet<&str> = commits
        .iter()
        .filter_map(|c| c.parents().first().map(String::as_str))
        .collect();

    // lane 0 的专座。SVN 混合图里主干是 SVN 链本身（行序最靠前的 `svn:N`），压过 master/main
    let svn_top = commits.iter().find(|c| c.id().starts_with("svn:"));
    let trunk = match svn_top {
        Some(c) => vec![c.id().to_string()],
        None if !main_local.is_empty() => by_row(&main_local),
        None => by_row(&main_remote),
    };

    let of_kind = |kind: &str| -> Vec<&RefPointer> {
        named.iter().copied().filter(|r| r.kind == kind).collect()
    };
    let mut tiers: Vec<Vec<String>> = vec![
        trunk,
        // 远程主干排在普通本地分支之前：本地 master 落后 origin/master 是常态
        by_row(&main_remote),
        by_row(&local),
        by_row(&of_kind("remote")),
        by_row(&of_kind("tag")),
        childless(commits),
    ];
    // 主干是「有第一父子提交就不独立成线」这条规则的唯一例外
    for tier in tiers.iter_mut().skip(1) {
        tier.retain(|h| !has_first_parent_child.contains(h.as_str()));
    }

    // 本地分支默认按 tip 行序认领；reflog 证据能纠正「后切出来、但刚提交过」的分支被画成原分支
    let trunk_tips: Vec<String> = tiers[0].iter().chain(tiers[1].iter()).cloned().collect();
    let local_tier = std::mem::take(&mut tiers[2]);
    tiers[2] = order_by_made_here(local_tier, &local, commits, &trunk_tips);

    let mut seen: HashSet<String> = HashSet::new();
    let mut tips = Vec::new();
    for tier in tiers {
        for hash in tier {
            if seen.insert(hash.clone()) {
                tips.push(hash);
            }
        }
    }
    tips
}

/// 从这些起点沿第一父链能走到的所有提交（只算图里有的）。
fn first_parent_chains<C: GraphCommit>(commits: &[C], starts: &[String]) -> HashSet<String> {
    let by_id: HashMap<&str, &C> = commits.iter().map(|c| (c.id(), c)).collect();
    let mut reached: HashSet<String> = HashSet::new();
    for start in starts {
        let mut cur: Option<&str> = Some(start.as_str());
        while let Some(id) = cur {
            let Some(c) = by_id.get(id) else { break };
            if !reached.insert(id.to_string()) {
                break;
            }
            cur = c.parents().first().map(String::as_str);
        }
    }
    reached
}

/// 按 reflog 证据调整本地分支的认领顺序；没有证据时原样返回（tip 行序）。
///
/// 两条分支的第一父链在主干之外汇合时，汇合处那个提交（分叉点）是在哪条分支上做的，
/// 那条分支就是原分支，排到另一条前面。只看分叉点；证据成环时按 tip 行序打破。
fn order_by_made_here<C: GraphCommit>(
    tips: Vec<String>,
    local: &[&RefPointer],
    commits: &[C],
    trunk_tips: &[String],
) -> Vec<String> {
    // 同一个提交上挂着两个本地分支时 hash 会重复
    let mut unique: Vec<String> = Vec::new();
    for t in &tips {
        if !unique.contains(t) {
            unique.push(t.clone());
        }
    }
    let tip_set: HashSet<&str> = unique.iter().map(String::as_str).collect();

    // 提交 → 在它上面新建过它的那些分支的 tip（保持插入顺序）
    let mut made_on: HashMap<&str, Vec<&str>> = HashMap::new();
    for r in local {
        if !tip_set.contains(r.hash.as_str()) {
            continue;
        }
        for oid in &r.made_here {
            let makers = made_on.entry(oid.as_str()).or_default();
            if !makers.contains(&r.hash.as_str()) {
                makers.push(r.hash.as_str());
            }
        }
    }
    if made_on.is_empty() {
        return tips;
    }

    let by_id: HashMap<&str, &C> = commits.iter().map(|c| (c.id(), c)).collect();
    let row_of = row_index(commits);
    let mut first_parent_children: HashMap<&str, usize> = HashMap::new();
    for c in commits {
        if let Some(p) = c.parents().first() {
            *first_parent_children.entry(p.as_str()).or_default() += 1;
        }
    }
    // 分叉点至少有两个以它为第一父的子，别的证据用不上
    made_on.retain(|oid, _| first_parent_children.get(oid).copied().unwrap_or(0) >= 2);
    // 行序里比最老的候选分叉点还靠下的提交不可能是分叉点，链走到那里就停
    let Some(last_evidence_row) = made_on
        .keys()
        .filter_map(|oid| row_of.get(oid).copied())
        .max()
    else {
        return tips;
    };

    // 主干先于所有本地分支认领，证据抢不走主干上的提交
    let trunk_claimed = first_parent_chains(commits, trunk_tips);
    let mut chain_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for tip in &unique {
        let mut chain: Vec<&str> = Vec::new();
        let mut cur: Option<&str> = Some(tip.as_str());
        while let Some(id) = cur {
            let Some(c) = by_id.get(id) else { break };
            if trunk_claimed.contains(id)
                || row_of.get(id).copied().unwrap_or(usize::MAX) > last_evidence_row
            {
                break;
            }
            chain.push(c.id());
            cur = c.parents().first().map(String::as_str);
        }
        chain_of.insert(tip.as_str(), chain);
    }
    // 只有做过证据提交的分支才可能被排到别人前面
    let mut chain_set_of: HashMap<&str, HashSet<&str>> = HashMap::new();
    for makers in made_on.values() {
        for maker in makers {
            chain_set_of.entry(maker).or_insert_with(|| {
                chain_of
                    .get(maker)
                    .map(|c| c.iter().copied().collect())
                    .unwrap_or_default()
            });
        }
    }

    // tip → 必须排在它前面的 tip
    let mut before: HashMap<&str, HashSet<&str>> = HashMap::new();
    for tip in &unique {
        let chain = &chain_of[tip.as_str()];
        for (i, oid) in chain.iter().enumerate() {
            let Some(makers) = made_on.get(oid) else {
                continue;
            };
            if makers.contains(&tip.as_str()) {
                continue;
            }
            for maker in makers {
                let Some(theirs) = chain_set_of.get(maker) else {
                    continue;
                };
                // 第一父链汇合之后就一直重合：oid 在对方链上、而 tip 走到 oid 之前那个提交不在，
                // 说明两条链在 oid 第一次汇合，oid 是分叉点
                if !theirs.contains(oid) || (i > 0 && theirs.contains(chain[i - 1])) {
                    continue;
                }
                before.entry(tip.as_str()).or_default().insert(maker);
            }
        }
    }

    let mut placed: HashSet<&str> = HashSet::new();
    let mut ordered: Vec<String> = Vec::new();
    let mut remaining: Vec<&str> = unique.iter().map(String::as_str).collect();
    while !remaining.is_empty() {
        let pick = remaining
            .iter()
            .position(|t| {
                before
                    .get(t)
                    .is_none_or(|deps| deps.iter().all(|u| placed.contains(u)))
            })
            .unwrap_or(0); // 成环：按行序打破
        let tip = remaining.remove(pick);
        placed.insert(tip);
        ordered.push(tip.to_string());
    }
    ordered
}

/// Pass 1：把每个提交划归一条分支线。
///
/// 按优先级从每个 tip 沿第一父链往下走，沿途还没主人的提交归该 tip；
/// 撞上已有主人的提交立即停止——那就是分叉点。
pub fn compute_owners<C: GraphCommit>(commits: &[C], refs: &[RefPointer]) -> OwnerAssignment {
    let row_of = row_index(commits);
    let by_id: HashMap<&str, &C> = commits.iter().map(|c| (c.id(), c)).collect();
    let mut out = OwnerAssignment::default();

    let claim = |out: &mut OwnerAssignment, start: &str| {
        if out.owner_of.contains_key(start) {
            return;
        }
        let Some(&row) = row_of.get(start) else {
            return;
        };
        let index = out.owners.len();
        let mut info = OwnerInfo {
            index,
            min_row: row,
            max_row: row,
        };

        let mut cur: Option<&str> = Some(start);
        while let Some(id) = cur {
            let Some(&r) = row_of.get(id) else { break };
            if out.owner_of.contains_key(id) {
                break;
            }
            out.owner_of.insert(id.to_string(), index);
            info.min_row = info.min_row.min(r);
            info.max_row = info.max_row.max(r);
            cur = by_id
                .get(id)
                .and_then(|c| c.parents().first())
                .map(String::as_str);
        }
        // 这条线还要在本车道里一直竖到分叉点（已归别人所有的第一父）那一行才拐出去。
        // 区间漏掉这段的话，装箱会把车道判成空闲让给别人，竖线就从别人的圆点上穿过去
        if let Some(r) = cur.and_then(|id| row_of.get(id)) {
            info.max_row = info.max_row.max(*r);
        }
        out.owners.push(info);
    };

    for tip in collect_tips(commits, refs) {
        claim(&mut out, &tip);
    }

    // 合并提交的第二父及以后只能经由第二父边到达，按行序补认领
    for commit in commits {
        let child_row = row_of.get(commit.id()).copied();
        for parent in commit.parents().iter().skip(1) {
            claim(&mut out, parent);
            // 第二父边画在父的车道里，从合并那行就开始占用，区间往上顶到合并行
            let (Some(owner), Some(child_row)) = (out.owner_of.get(parent).copied(), child_row)
            else {
                continue;
            };
            if child_row < out.owners[owner].min_row {
                out.owners[owner].min_row = child_row;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::lane_branch::{compute_lane_branches, LaneBranch};
    use crate::graph::test_support::{node, r};

    // ---- collectTips ----

    #[test]
    fn master_first_even_if_its_tip_is_older() {
        // 把 master 排在最前面，哪怕它的 tip 比别的分支旧
        let commits = [node("f1", &["m1"]), node("m1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/feature", "f1", "branch"),
            r("refs/heads/master", "m1", "branch"),
        ];
        assert_eq!(collect_tips(&commits, &refs)[0], "m1");
    }

    #[test]
    fn falls_back_to_origin_master_without_local_master() {
        let commits = [node("f1", &["m1"]), node("m1", &[])];
        let refs = [
            r("refs/heads/feature", "f1", "branch"),
            r("refs/remotes/origin/master", "m1", "remote"),
        ];
        assert_eq!(collect_tips(&commits, &refs)[0], "m1");
    }

    #[test]
    fn remote_trunk_ranks_before_ordinary_local_branches_when_master_lags() {
        // 本地 master 落后 origin/master 时，远程主干排在普通本地分支之前
        let commits = [
            node("om", &["t"]),
            node("w1", &["t"]),
            node("t", &["m"]),
            node("m", &[]),
        ];
        let refs = [
            r("refs/heads/master", "m", "branch"),
            r("refs/heads/w", "w1", "branch"),
            r("refs/remotes/origin/master", "om", "remote"),
        ];
        let tips = collect_tips(&commits, &refs);
        assert_eq!(tips[0], "m");
        let pos = |h: &str| tips.iter().position(|t| t == h).unwrap();
        assert!(pos("om") < pos("w1"));
    }

    #[test]
    fn commits_with_a_first_parent_child_do_not_start_a_line() {
        // 有子以它为第一父的提交不独立成线
        let commits = [
            node("f1", &["om"]),
            node("om", &["t"]),
            node("t", &["m"]),
            node("m", &[]),
        ];
        let refs = [
            r("refs/heads/master", "m", "branch"),
            r("refs/heads/feature", "f1", "branch"),
            r("refs/remotes/origin/master", "om", "remote"),
        ];
        let tips = collect_tips(&commits, &refs);
        assert!(!tips.contains(&"om".to_string()));
        assert!(tips.contains(&"f1".to_string()));
    }

    #[test]
    fn trunk_is_the_only_exception() {
        // 主干是唯一例外：有分支骑在头上也照样独立成线
        let commits = [node("t", &["m"]), node("m", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m", "branch"),
            r("refs/heads/t", "t", "branch"),
        ];
        assert_eq!(collect_tips(&commits, &refs)[0], "m");
    }

    #[test]
    fn without_any_master_lane_0_goes_to_next_tier() {
        let commits = [node("d1", &["d0"]), node("d0", &[])];
        let refs = [r("refs/heads/develop", "d1", "branch")];
        assert_eq!(collect_tips(&commits, &refs)[0], "d1");
    }

    #[test]
    fn ignores_head_ref_so_checkout_does_not_change_the_graph() {
        let commits = [node("f1", &["m1"]), node("m1", &[])];
        let with_head = [
            r("HEAD", "f1", "head"),
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/feature", "f1", "branch"),
        ];
        let without_head = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/feature", "f1", "branch"),
        ];
        assert_eq!(
            collect_tips(&commits, &with_head),
            collect_tips(&commits, &without_head)
        );
        assert_eq!(collect_tips(&commits, &with_head)[0], "m1");
    }

    #[test]
    fn local_and_remote_on_same_hash_count_once() {
        let commits = [node("m1", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/remotes/origin/master", "m1", "remote"),
        ];
        assert_eq!(collect_tips(&commits, &refs), vec!["m1"]);
    }

    #[test]
    fn childless_dangling_commits_are_tips() {
        let commits = [
            node("dangling", &["m0"]),
            node("m1", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [r("refs/heads/master", "m1", "branch")];
        assert!(collect_tips(&commits, &refs).contains(&"dangling".to_string()));
    }

    #[test]
    fn skips_refs_pointing_outside_the_graph() {
        let commits = [node("m1", &[])];
        let refs = [r("refs/heads/old", "not-in-graph", "branch")];
        assert_eq!(collect_tips(&commits, &refs), vec!["m1"]);
    }

    // ---- computeOwners ----

    #[test]
    fn feature_and_master_are_different_owners_fork_point_goes_to_master() {
        let commits = [node("f1", &["m1"]), node("m1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/feature", "f1", "branch"),
        ];
        let a = compute_owners(&commits, &refs);
        assert_eq!(a.owner_of["m1"], 0);
        assert_eq!(a.owner_of["m0"], 0);
        assert_ne!(a.owner_of["f1"], 0);
    }

    #[test]
    fn owner_0_spans_its_whole_first_parent_chain() {
        let commits = [node("m2", &["m1"]), node("m1", &["m0"]), node("m0", &[])];
        let refs = [r("refs/heads/master", "m2", "branch")];
        let a = compute_owners(&commits, &refs);
        assert_eq!(
            a.owners[0],
            OwnerInfo {
                index: 0,
                min_row: 0,
                max_row: 2
            }
        );
    }

    #[test]
    fn second_parent_of_a_merge_opens_a_new_owner() {
        let commits = [
            node("merge", &["m1", "b1"]),
            node("b1", &["m0"]),
            node("m1", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [r("refs/heads/master", "merge", "branch")];
        let a = compute_owners(&commits, &refs);
        assert!(a.owner_of.contains_key("b1"));
        assert_ne!(a.owner_of["b1"], a.owner_of["m1"]);
    }

    #[test]
    fn every_commit_has_an_owner() {
        let commits = [
            node("merge", &["m1", "b2"]),
            node("b2", &["b1"]),
            node("m1", &["m0"]),
            node("b1", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [r("refs/heads/master", "merge", "branch")];
        let a = compute_owners(&commits, &refs);
        for c in &commits {
            assert!(a.owner_of.contains_key(&c.id), "{} 没有主人", c.id);
        }
    }

    #[test]
    fn stops_instead_of_crashing_when_parent_is_missing() {
        let commits = [node("c1", &["truncated"])];
        let a = compute_owners(&commits, &[]);
        assert_eq!(a.owner_of["c1"], 0);
        assert!(!a.owner_of.contains_key("truncated"));
    }

    // ---- 按 reflog 证据判定分叉方向 ----

    /// mobile 上做了 e、f，design 从 f 切出来做了 x1、x2；design 的 tip 比 mobile 的新。
    fn evidence_commits() -> Vec<crate::graph::test_support::Node> {
        vec![
            node("x2", &["x1"]),
            node("y1", &["f"]),
            node("x1", &["f"]),
            node("f", &["e"]),
            node("e", &["m"]),
            node("m", &[]),
        ]
    }

    fn branch(name: &str, hash: &str, made_here: &[&str]) -> RefPointer {
        let mut p = r(&format!("refs/heads/{name}"), hash, "branch");
        p.made_here = made_here.iter().map(|s| s.to_string()).collect();
        p
    }

    fn master() -> RefPointer {
        branch("master", "m", &["m"])
    }

    #[test]
    fn shared_segment_goes_to_the_branch_that_made_the_fork_point() {
        // 共享的那段归 reflog 里做了分叉点的分支，哪怕它的 tip 更旧
        let commits = evidence_commits();
        let refs = [
            master(),
            branch("design", "x2", &["x2", "x1"]),
            branch("mobile", "y1", &["f", "e"]),
        ];
        let a = compute_owners(&commits, &refs);
        assert_eq!(a.owner_of["f"], a.owner_of["y1"]);
        assert_eq!(a.owner_of["e"], a.owner_of["y1"]);
        assert_ne!(a.owner_of["x1"], a.owner_of["f"]);
        assert_eq!(
            compute_lane_branches(&commits, &refs).get("f"),
            Some(&LaneBranch::Branch {
                names: vec!["mobile".into()]
            })
        );
    }

    #[test]
    fn without_evidence_falls_back_to_tip_row_order() {
        let commits = evidence_commits();
        let refs = [
            master(),
            branch("design", "x2", &[]),
            branch("mobile", "y1", &[]),
        ];
        let a = compute_owners(&commits, &refs);
        assert_eq!(a.owner_of["f"], a.owner_of["x2"]);
    }

    #[test]
    fn only_the_fork_point_counts() {
        // mobile 的证据只有 e：分叉点 f 没有证据，不能凭更老的 e 反推
        let commits = evidence_commits();
        let refs = [
            master(),
            branch("design", "x2", &["x2", "x1"]),
            branch("mobile", "y1", &["e"]),
        ];
        let a = compute_owners(&commits, &refs);
        assert_eq!(a.owner_of["f"], a.owner_of["x2"]);
    }

    #[test]
    fn evidence_off_the_branch_chain_does_not_count() {
        // amend 掉的旧提交照样留在 reflog 里，它已经不在分支上了
        let commits = evidence_commits();
        let refs = [
            master(),
            branch("design", "x2", &["x2"]),
            branch("mobile", "y1", &["gone", "x1"]),
        ];
        let a = compute_owners(&commits, &refs);
        assert_eq!(a.owner_of["f"], a.owner_of["x2"]);
    }

    #[test]
    fn trunk_still_claims_first() {
        // e 是在 feature 上做的，后来 master 快进到了它
        let trunk = [node("g1", &["e"]), node("e", &["m"]), node("m", &[])];
        let refs = [
            branch("master", "e", &["m"]),
            branch("feature", "g1", &["g1", "e"]),
        ];
        let a = compute_owners(&trunk, &refs);
        assert_eq!(a.owner_of["e"], 0);
        assert_ne!(a.owner_of["g1"], 0);
    }

    #[test]
    fn evidence_works_without_master() {
        let commits = evidence_commits();
        let refs = [
            branch("design", "x2", &["x2", "x1"]),
            branch("mobile", "y1", &["f", "e"]),
        ];
        let a = compute_owners(&commits, &refs);
        assert_eq!(a.owner_of["f"], a.owner_of["y1"]);
        assert_ne!(a.owner_of["x1"], a.owner_of["f"]);
    }

    #[test]
    fn commits_below_the_oldest_evidence_do_not_matter() {
        // 两条链在证据范围之外才汇合：没有可用的分叉点证据，按行序
        let deep = [
            node("a1", &["a0"]),
            node("b1", &["b0"]),
            node("a0", &["r"]),
            node("b0", &["r"]),
            node("r", &[]),
        ];
        let refs = [branch("a", "a1", &["a1"]), branch("b", "b1", &["b1"])];
        assert_eq!(collect_tips(&deep, &refs)[..2], ["a1", "b1"]);
    }

    #[test]
    fn both_claiming_the_fork_point_falls_back_to_row_order_without_looping() {
        let commits = evidence_commits();
        let refs = [
            master(),
            branch("design", "x2", &["f"]),
            branch("mobile", "y1", &["f"]),
        ];
        let a = compute_owners(&commits, &refs);
        assert_eq!(a.owner_of["f"], a.owner_of["x2"]);
    }

    #[test]
    fn evidence_is_transitive_across_three_branches() {
        // a 做了 p，b 从 p 切出做了 q，c 从 q 切出。tip 行序是 c、b、a，正好全反
        let chain = [
            node("c1", &["q"]),
            node("b1", &["q"]),
            node("a1", &["p"]),
            node("q", &["p"]),
            node("p", &["m"]),
            node("m", &[]),
        ];
        let refs = [
            master(),
            branch("c", "c1", &["c1"]),
            branch("b", "b1", &["q"]),
            branch("a", "a1", &["a1", "p"]),
        ];
        let a = compute_owners(&chain, &refs);
        assert_eq!(a.owner_of["p"], a.owner_of["a1"]);
        assert_eq!(a.owner_of["q"], a.owner_of["b1"]);
        assert_ne!(a.owner_of["c1"], a.owner_of["q"]);
    }
}
