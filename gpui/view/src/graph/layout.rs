//! Pass 2：把每个 owner 装箱到一条车道。移植自 `src/engine/layout.ts`，
//! 测试对应 `tests/vitest/layout.test.ts`。

use super::owners::{compute_owners, OwnerInfo, WORKDIR_ID};
use super::GraphCommit;
use jkk_core::engine::refs::RefPointer;
use std::collections::HashMap;

/// 布局后的一行。提交本身按 `row` 回到输入切片里取。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutNode {
    pub id: String,
    pub row: usize,
    pub lane: usize,
    pub parents: Vec<LayoutParent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutParent {
    pub hash: String,
    /// 父提交实际落到的车道；父不在数据里（历史被截断）时是 0。
    pub lane: usize,
    pub is_main: bool,
}

/// 复用车道前要求的垂直间隔（行）。
///
/// 上一个占用者刚结束、下一条分支紧接着开始时，两段线在同一列里首尾相接，看上去就是
/// 一条连续的线，合并点从视觉上消失。间隔不够就另开一列。
const LANE_REUSE_GAP: i64 = 2;

/// 把每个 owner 映射到一条车道，返回 owner index → lane。
///
/// owner 0（主干）固定 lane 0 且不被复用；其余按 min_row 升序，各自挑第一条
/// 「当前占用者已经结束」的车道。车道数只取决于行区间重叠的分支数，而不是分支总数。
pub fn pack_lanes(owners: &[OwnerInfo]) -> Vec<usize> {
    let mut lane_of = vec![0usize; owners.len()];
    // lane → 当前占用者的 max_row；i64::MIN 表示没被用过（不能用 -1：min_row = 0 时会误判占用）
    let mut lane_end: Vec<i64> = Vec::new();

    let mut order: Vec<&OwnerInfo> = owners.iter().collect();
    order.sort_by_key(|o| (o.min_row, o.index));
    for owner in order {
        let lane = if owner.index == 0 {
            0
        } else {
            // 从 1 开始找：lane 0 是主干的专座
            let mut lane = 1;
            while lane < lane_end.len() && lane_end[lane] >= owner.min_row as i64 - LANE_REUSE_GAP {
                lane += 1;
            }
            lane
        };
        if lane_end.len() <= lane {
            lane_end.resize(lane + 1, i64::MIN);
        }
        lane_end[lane] = owner.max_row as i64;
        if let Some(slot) = lane_of.get_mut(owner.index) {
            *slot = lane;
        }
    }
    lane_of
}

/// 两趟布局：先算归属，再把 owner 装箱到车道。`refs` 为空时退化成按悬空 tip 分线。
pub fn compute_layout<C: GraphCommit>(commits: &[C], refs: &[RefPointer]) -> Vec<LayoutNode> {
    // 工作区伪行不参与归属与装箱，否则 HEAD 在哪个分支就会挤动别人的车道，图跟着 checkout 变。
    // 已知残留（与 TS 版相同）：伪行连向 HEAD 的虚线没算进任何车道区间
    let real: Vec<&C> = commits.iter().filter(|c| c.id() != WORKDIR_ID).collect();
    let assignment = compute_owners(&real, refs);
    let lane_of_owner = pack_lanes(&assignment.owners);

    let lane_of_commit: HashMap<&str, usize> = assignment
        .owner_of
        .iter()
        .map(|(id, owner)| (id.as_str(), lane_of_owner.get(*owner).copied().unwrap_or(0)))
        .collect();
    let lane_of = |id: &str| lane_of_commit.get(id).copied().unwrap_or(0);

    commits
        .iter()
        .enumerate()
        .map(|(row, commit)| LayoutNode {
            id: commit.id().to_string(),
            row,
            // 伪行直接取父节点的车道
            lane: if commit.id() == WORKDIR_ID {
                lane_of(commit.parents().first().map(String::as_str).unwrap_or(""))
            } else {
                lane_of(commit.id())
            },
            parents: commit
                .parents()
                .iter()
                .enumerate()
                .map(|(idx, hash)| LayoutParent {
                    hash: hash.clone(),
                    lane: lane_of(hash),
                    is_main: idx == 0,
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::test_support::{node, r};

    fn lanes(rows: &[LayoutNode]) -> HashMap<String, usize> {
        rows.iter().map(|n| (n.id.clone(), n.lane)).collect()
    }

    fn owner(index: usize, min_row: usize, max_row: usize) -> OwnerInfo {
        OwnerInfo {
            index,
            min_row,
            max_row,
        }
    }

    // ---- computeLayout ----

    #[test]
    fn lays_out_linear_history_on_single_lane() {
        let commits = [node("c3", &["c2"]), node("c2", &["c1"]), node("c1", &[])];
        let layout = compute_layout(&commits, &[]);
        assert!(layout.iter().all(|n| n.lane == 0));
        assert_eq!(layout[0].parents[0].lane, 0);
    }

    #[test]
    fn puts_branch_on_new_lane() {
        let commits = [node("c3", &["c1"]), node("c2", &["c1"]), node("c1", &[])];
        let layout = compute_layout(&commits, &[]);
        assert_ne!(layout[0].lane, layout[1].lane);
        assert_eq!(layout[2].lane, 0);
    }

    #[test]
    fn assigns_secondary_parent_to_own_lane_on_merge() {
        let commits = [
            node("c4", &["c3", "c2"]),
            node("c3", &["c1"]),
            node("c2", &["c1"]),
            node("c1", &[]),
        ];
        let layout = compute_layout(&commits, &[]);
        let merge = &layout[0];
        assert_eq!(merge.parents[0].lane, merge.lane);
        assert_ne!(merge.parents[1].lane, merge.lane);
    }

    // ---- packLanes ----

    #[test]
    fn owner_0_always_takes_lane_0() {
        assert_eq!(pack_lanes(&[owner(0, 0, 5)]), vec![0]);
    }

    #[test]
    fn non_overlapping_owners_share_a_lane() {
        // 这条是「20 个分支不会变成 20 列」的唯一依据
        let l = pack_lanes(&[owner(0, 0, 20), owner(1, 1, 3), owner(2, 8, 10)]);
        assert_eq!(l[0], 0);
        assert_eq!(l[1], l[2]);
        assert_ne!(l[1], 0);
    }

    #[test]
    fn overlapping_owners_take_different_lanes() {
        let l = pack_lanes(&[owner(0, 0, 20), owner(1, 1, 9), owner(2, 5, 12)]);
        assert_ne!(l[0], l[1]);
        assert_ne!(l[1], l[2]);
        assert_ne!(l[0], l[2]);
    }

    #[test]
    fn adjacent_owners_do_not_reuse_a_lane() {
        // 首尾相接会成一条「假连续」的线，合并点从视觉上消失
        let l = pack_lanes(&[owner(0, 0, 30), owner(1, 1, 13), owner(2, 14, 25)]);
        assert_ne!(l[1], l[2]);
    }

    #[test]
    fn owners_far_enough_apart_still_reuse_a_lane() {
        let l = pack_lanes(&[owner(0, 0, 30), owner(1, 1, 3), owner(2, 10, 15)]);
        assert_eq!(l[1], l[2]);
    }

    #[test]
    fn first_branch_lane_starting_at_row_0_is_not_misjudged_as_taken() {
        let l = pack_lanes(&[owner(0, 5, 30), owner(1, 0, 4)]);
        assert_eq!(l[1], 1);
    }

    #[test]
    fn trunk_lane_is_never_reused() {
        let l = pack_lanes(&[owner(0, 0, 1), owner(1, 5, 9)]);
        assert_eq!(l[0], 0);
        assert_ne!(l[1], 0);
    }

    // ---- computeLayout 按分支归属分车道 ----

    #[test]
    fn branch_riding_on_master_gets_its_own_lane() {
        let commits = [node("f1", &["m1"]), node("m1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/feature", "f1", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!(l["m1"], 0);
        assert_eq!(l["m0"], 0);
        assert_ne!(l["f1"], 0);
    }

    #[test]
    fn switching_head_changes_no_lane() {
        let commits = [node("f1", &["m1"]), node("m1", &["m0"]), node("m0", &[])];
        // jkk-core 的 RefPointer 没有 Clone，每份单独建
        let base = || {
            vec![
                r("refs/heads/master", "m1", "branch"),
                r("refs/heads/feature", "f1", "branch"),
            ]
        };
        let mut on_master = base();
        on_master.push(r("HEAD", "m1", "head"));
        let mut on_feature = base();
        on_feature.push(r("HEAD", "f1", "head"));
        assert_eq!(
            lanes(&compute_layout(&commits, &on_feature)),
            lanes(&compute_layout(&commits, &on_master))
        );
    }

    #[test]
    fn layout_parent_lane_is_where_the_parent_actually_sits() {
        let commits = [node("f1", &["m1"]), node("m1", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/feature", "f1", "branch"),
        ];
        let rows = compute_layout(&commits, &refs);
        assert_eq!(rows[0].parents[0].lane, rows[1].lane);
    }

    #[test]
    fn rows_crossed_by_a_short_branch_out_edge_are_not_reused() {
        // a1 的线要在自己的车道里从第 0 行一路竖到第 5 行才拐进 lane 0
        let commits = [
            node("a1", &["m2"]),
            node("m0", &["m1"]),
            node("m1", &["m2"]),
            node("b1", &["b2"]),
            node("b2", &["m2"]),
            node("m2", &[]),
        ];
        let refs = [
            r("refs/heads/master", "m0", "branch"),
            r("refs/heads/a", "a1", "branch"),
            r("refs/heads/b", "b1", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_ne!(l["a1"], l["b1"]);
        assert_ne!(l["a1"], l["b2"]);
    }

    #[test]
    fn rows_crossed_by_a_second_parent_edge_are_not_reused() {
        let commits = [
            node("c", &["m1", "p1"]),
            node("y1", &["y2"]),
            node("y2", &["m1"]),
            node("m1", &["m2"]),
            node("m2", &["m3"]),
            node("m3", &["m4"]),
            node("m4", &["m5"]),
            node("m5", &["m6"]),
            node("m6", &["m7"]),
            node("m7", &["m8"]),
            node("p1", &["m8"]),
            node("m8", &[]),
        ];
        let refs = [
            r("refs/heads/master", "c", "branch"),
            r("refs/heads/y", "y1", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_ne!(l["p1"], l["y1"]);
        assert_ne!(l["p1"], l["y2"]);
    }

    #[test]
    fn branches_with_non_overlapping_line_spans_still_share_a_lane() {
        let commits = [
            node("a1", &["m1"]),
            node("m0", &["m1"]),
            node("m1", &["m2"]),
            node("m2", &["m3"]),
            node("m3", &["m4"]),
            node("b1", &["m5"]),
            node("m4", &["m5"]),
            node("m5", &["m6"]),
            node("m6", &[]),
        ];
        let refs = [
            r("refs/heads/master", "m0", "branch"),
            r("refs/heads/a", "a1", "branch"),
            r("refs/heads/b", "b1", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!(l["a1"], l["b1"]);
        assert_ne!(l["a1"], 0);
    }

    #[test]
    fn origin_master_ahead_of_local_master_is_one_continuous_line() {
        let commits = [
            node("om", &["t"]),
            node("w1", &["t"]),
            node("t", &["m"]),
            node("w2", &["m"]),
            node("m", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [
            r("refs/heads/master", "m", "branch"),
            r("refs/remotes/origin/master", "om", "remote"),
            r("refs/heads/w1", "w1", "branch"),
            r("refs/heads/w2", "w2", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!(l["m"], 0);
        assert_eq!(l["m0"], 0);
        assert_eq!(l["om"], l["t"]);
        assert_ne!(l["om"], 0);
        assert_ne!(l["w1"], l["om"]);
        assert_ne!(l["w2"], l["om"]);
    }

    #[test]
    fn branch_riding_on_origin_master_shares_its_lane() {
        let commits = [
            node("f1", &["om"]),
            node("om", &["t"]),
            node("t", &["m"]),
            node("m", &[]),
        ];
        let refs = [
            r("refs/heads/master", "m", "branch"),
            r("refs/remotes/origin/master", "om", "remote"),
            r("refs/heads/feature", "f1", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!(l["m"], 0);
        assert_eq!(l["f1"], l["om"]);
        assert_eq!(l["om"], l["t"]);
        assert_ne!(l["f1"], 0);
    }

    #[test]
    fn newer_side_takes_lane_0_when_master_and_origin_master_diverge() {
        let commits = [
            node("lm", &["base"]),
            node("om", &["base"]),
            node("base", &[]),
        ];
        let refs = [
            r("refs/heads/master", "lm", "branch"),
            r("refs/remotes/origin/master", "om", "remote"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!(l["lm"], 0);
        assert_eq!(l["base"], 0);
        assert_ne!(l["om"], 0);
    }

    #[test]
    fn no_refs_does_not_crash() {
        let rows = compute_layout(&[node("c2", &["c1"]), node("c1", &[])], &[]);
        assert_eq!(rows.iter().map(|r| r.lane).collect::<Vec<_>>(), vec![0, 0]);
    }

    #[test]
    fn missing_parent_lane_degrades_to_0() {
        let rows = compute_layout(&[node("c1", &["truncated"])], &[]);
        assert_eq!(rows[0].parents[0].lane, 0);
    }

    #[test]
    fn svn_trunk_takes_lane_0_in_hybrid_graph() {
        let commits = [
            node("g", &["mf"]),
            node("f", &["svn:3"]),
            node("d", &["svn:3"]),
            node("mf", &["svn:2"]),
            node("a", &["svn:1"]),
            node("svn:3", &["svn:2"]),
            node("svn:2", &["svn:1"]),
            node("svn:1", &[]),
        ];
        let refs = [
            r("refs/heads/grow", "g", "branch"),
            r("refs/heads/feature", "f", "branch"),
            r("refs/heads/work", "d", "branch"),
            r("refs/heads/keep-a", "a", "branch"),
            r("refs/heads/svn/base", "svn:3", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!([l["svn:3"], l["svn:2"], l["svn:1"]], [0, 0, 0]);
        for id in ["g", "f", "d", "mf", "a"] {
            assert_ne!(l[id], 0, "{id} 不该挤进 lane 0");
        }
    }

    #[test]
    fn newer_svn_revision_is_on_lane_0_too() {
        let commits = [
            node("svn:4", &["svn:3"]),
            node("d", &["svn:3"]),
            node("svn:3", &["svn:2"]),
            node("svn:2", &[]),
        ];
        let refs = [
            r("refs/heads/work", "d", "branch"),
            r("refs/heads/svn/base", "svn:3", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!([l["svn:4"], l["svn:3"], l["svn:2"]], [0, 0, 0]);
        assert_ne!(l["d"], 0);
    }

    #[test]
    fn svn_base_branch_in_plain_git_repo_does_not_steal_lane_0() {
        let commits = [node("b1", &["m1"]), node("m1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/svn/base", "b1", "branch"),
            r("refs/heads/master", "m1", "branch"),
        ];
        let l = lanes(&compute_layout(&commits, &refs));
        assert_eq!(l["m1"], 0);
        assert_ne!(l["b1"], 0);
    }
}
