//! 一个提交画在哪条分支的车道上。移植自 `src/engine/laneBranch.ts`，
//! 测试对应 `tests/vitest/laneBranch.test.ts`。

use super::owners::{compute_owners, WORKDIR_ID};
use super::ref_pills::build_ref_pills;
use super::GraphCommit;
use jkk_core::engine::refs::RefPointer;
use std::collections::{HashMap, HashSet};

/// 刻意只给一个答案，不是 `git branch --contains`：master 上的老提交被所有从它切出去的
/// 分支包含，列一长串反而认不出它在哪条线上（2026-10-17 用户选定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaneBranch {
    /// 车道顶端挂着的分支名；本地与同提交上的同名远程合成一个，和图上标签一致
    Branch { names: Vec<String> },
    /// 车道顶端没名字（合并后删了），报合并进去的那条分支；离它最近的那次合并排前面
    Merged { into: Vec<String> },
    /// SVN 混合图的主干
    Svn,
    /// 游离 HEAD、只挂 tag 等：既没名字也没被合并过
    None,
}

/// 详情面板「分支」一栏的文字。
pub fn format_lane_branch(lane: &LaneBranch) -> String {
    match lane {
        LaneBranch::Branch { names } => names.join(", "),
        LaneBranch::Merged { into } => format!("已合并进 {}", into.join(", ")),
        LaneBranch::Svn => "SVN 主线".to_string(),
        LaneBranch::None => "无分支".to_string(),
    }
}

/// 算出图上每个提交所在车道的分支归属。
///
/// 车道划分直接复用布局的 `compute_owners`，输入与 `compute_layout` 相同，所以这里报的
/// 分支就是图上那条线。工作区伪行与图外提交查不到。
pub fn compute_lane_branches<C: GraphCommit>(
    commits: &[C],
    refs: &[RefPointer],
) -> HashMap<String, LaneBranch> {
    let real: Vec<&C> = commits.iter().filter(|c| c.id() != WORKDIR_ID).collect();
    let assignment = compute_owners(&real, refs);
    let owner_of = &assignment.owner_of;

    // owner 的起点就是它行序最靠前的自有提交：认领沿第一父链只往下走。
    // 不能用 OwnerInfo.min_row——第二父边会把它顶到合并那一行
    let mut tip_of: Vec<Option<&str>> = vec![None; assignment.owners.len()];
    // 已删分支要顺着「谁把我的 tip 当第二父合并了」往上找。按行序收完再整体反转，离 tip 最近的排前面
    let mut mergers_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for c in &real {
        if let Some(&owner) = owner_of.get(c.id()) {
            if tip_of[owner].is_none() {
                tip_of[owner] = Some(c.id());
            }
        }
        for p in c.parents().iter().skip(1) {
            mergers_of.entry(p.as_str()).or_default().push(c.id());
        }
    }
    for list in mergers_of.values_mut() {
        list.reverse();
    }

    let mut refs_at: HashMap<&str, Vec<&RefPointer>> = HashMap::new();
    for r in refs {
        if r.kind == "branch" || r.kind == "remote" {
            refs_at.entry(r.hash.as_str()).or_default().push(r);
        }
    }

    let ctx = Ctx {
        tip_of: &tip_of,
        mergers_of: &mergers_of,
        refs_at: &refs_at,
        owner_of,
    };
    let mut memo: HashMap<usize, LaneBranch> = HashMap::new();
    let mut out = HashMap::with_capacity(owner_of.len());
    // 按行序解析，与 TS 遍历 Map 的插入顺序一致。memo 让结果与顺序无关的前提是 owner 之间不成环，
    // 拓扑序输入保证这一点；按行序走就不必依赖它（脏数据成环时也和 TS 给同样的答案）
    for c in &real {
        let Some(&owner) = owner_of.get(c.id()) else {
            continue;
        };
        let lane = ctx.resolve(owner, &mut HashSet::new(), &mut memo);
        out.insert(c.id().to_string(), lane);
    }
    out
}

struct Ctx<'a> {
    tip_of: &'a [Option<&'a str>],
    mergers_of: &'a HashMap<&'a str, Vec<&'a str>>,
    refs_at: &'a HashMap<&'a str, Vec<&'a RefPointer>>,
    owner_of: &'a HashMap<String, usize>,
}

impl Ctx<'_> {
    fn resolve(
        &self,
        owner: usize,
        visiting: &mut HashSet<usize>,
        memo: &mut HashMap<usize, LaneBranch>,
    ) -> LaneBranch {
        if let Some(cached) = memo.get(&owner) {
            return cached.clone();
        }
        // 每个 owner 至少认领了一个提交，tip 必然存在；防御起见缺了就当没有分支
        let Some(tip) = self.tip_of.get(owner).copied().flatten() else {
            return LaneBranch::None;
        };
        let result = if tip.starts_with("svn:") {
            LaneBranch::Svn
        } else {
            let at_tip = self.refs_at.get(tip).map(Vec::as_slice).unwrap_or(&[]);
            let names: Vec<String> = build_ref_pills(at_tip.iter().copied())
                .into_iter()
                .map(|p| p.label.to_string())
                .collect();
            if !names.is_empty() {
                LaneBranch::Branch { names }
            } else {
                // 图是 DAG，按理不会成环；visiting 只是防御，不让脏数据把递归跑飞
                visiting.insert(owner);
                // 保持插入顺序的去重
                let mut into: Vec<String> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                for merger in self.mergers_of.get(tip).map(Vec::as_slice).unwrap_or(&[]) {
                    let Some(&next) = self.owner_of.get(*merger) else {
                        continue;
                    };
                    if visiting.contains(&next) {
                        continue;
                    }
                    let found = match self.resolve(next, visiting, memo) {
                        LaneBranch::Branch { names } => names,
                        LaneBranch::Merged { into } => into,
                        up @ LaneBranch::Svn => vec![format_lane_branch(&up)],
                        LaneBranch::None => Vec::new(),
                    };
                    for name in found {
                        if seen.insert(name.clone()) {
                            into.push(name);
                        }
                    }
                }
                visiting.remove(&owner);
                if into.is_empty() {
                    LaneBranch::None
                } else {
                    LaneBranch::Merged { into }
                }
            }
        };
        memo.insert(owner, result.clone());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::test_support::{node, r};

    fn branch(names: &[&str]) -> LaneBranch {
        LaneBranch::Branch {
            names: names.iter().map(|s| s.to_string()).collect(),
        }
    }
    fn merged(into: &[&str]) -> LaneBranch {
        LaneBranch::Merged {
            into: into.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn old_trunk_commit_reports_only_master() {
        // 主干车道上的老提交只报 master，不报从它切出去的分支
        let commits = [node("f1", &["m1"]), node("m1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/feature", "f1", "branch"),
            r("refs/heads/master", "m1", "branch"),
        ];
        let lanes = compute_lane_branches(&commits, &refs);
        assert_eq!(lanes["m0"], branch(&["master"]));
        assert_eq!(lanes["f1"], branch(&["feature"]));
    }

    #[test]
    fn commits_between_tip_and_fork_belong_to_the_branch() {
        let commits = [
            node("m1", &["m0"]),
            node("f2", &["f1"]),
            node("f1", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/feature/x", "f2", "branch"),
        ];
        assert_eq!(
            compute_lane_branches(&commits, &refs)["f1"],
            branch(&["feature/x"])
        );
    }

    #[test]
    fn local_and_same_name_remote_report_local_name_only() {
        let commits = [node("m1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/remotes/origin/master", "m1", "remote"),
        ];
        assert_eq!(
            compute_lane_branches(&commits, &refs)["m0"],
            branch(&["master"])
        );
    }

    #[test]
    fn remote_only_lane_reports_prefixed_name() {
        let commits = [node("m1", &["m0"]), node("r1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/remotes/origin/feat", "r1", "remote"),
        ];
        assert_eq!(
            compute_lane_branches(&commits, &refs)["r1"],
            branch(&["origin/feat"])
        );
    }

    #[test]
    fn several_names_on_one_tip_are_all_listed_tags_excluded() {
        let commits = [node("m1", &["m0"]), node("a1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/a", "a1", "branch"),
            r("refs/tags/v1", "a1", "tag"),
            r("refs/heads/b", "a1", "branch"),
        ];
        assert_eq!(
            compute_lane_branches(&commits, &refs)["a1"],
            branch(&["a", "b"])
        );
    }

    #[test]
    fn deleted_branch_after_merge_reports_merged_into() {
        // feature 合进 master 后删了：f1、f2 仍独占一条车道，但顶上没有名字
        let commits = [
            node("M", &["m1", "f2"]),
            node("f2", &["f1"]),
            node("f1", &["m0"]),
            node("m1", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [r("refs/heads/master", "M", "branch")];
        let lanes = compute_lane_branches(&commits, &refs);
        assert_eq!(lanes["f1"], merged(&["master"]));
        assert_eq!(lanes["f2"], merged(&["master"]));
    }

    #[test]
    fn walks_up_to_first_named_branch_when_merge_target_also_deleted() {
        // B 合进 A，A 合进 master，A、B 都删了
        let commits = [
            node("M", &["m0", "A2"]),
            node("A2", &["A1", "B1"]),
            node("B1", &["m0"]),
            node("A1", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [r("refs/heads/master", "M", "branch")];
        let lanes = compute_lane_branches(&commits, &refs);
        assert_eq!(lanes["A1"], merged(&["master"]));
        assert_eq!(lanes["B1"], merged(&["master"]));
    }

    #[test]
    fn merged_into_two_branches_lists_both_nearest_first() {
        let commits = [
            node("M2", &["M1", "f1"]),
            node("D", &["m0", "f1"]),
            node("M1", &["m0"]),
            node("f1", &["m0"]),
            node("m0", &[]),
        ];
        let refs = [
            r("refs/heads/master", "M2", "branch"),
            r("refs/heads/dev", "D", "branch"),
        ];
        // D 在 M2 之后一行，更老，是更早的那次合并
        assert_eq!(
            compute_lane_branches(&commits, &refs)["f1"],
            merged(&["dev", "master"])
        );
    }

    #[test]
    fn detached_head_commit_has_no_branch() {
        let commits = [node("d1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m0", "branch"),
            r("HEAD", "d1", "head"),
        ];
        assert_eq!(
            compute_lane_branches(&commits, &refs)["d1"],
            LaneBranch::None
        );
    }

    #[test]
    fn tag_only_lane_has_no_branch() {
        let commits = [node("m1", &["m0"]), node("t1", &["m0"]), node("m0", &[])];
        let refs = [
            r("refs/heads/master", "m1", "branch"),
            r("refs/tags/v1", "t1", "tag"),
        ];
        assert_eq!(
            compute_lane_branches(&commits, &refs)["t1"],
            LaneBranch::None
        );
    }

    #[test]
    fn svn_trunk_nodes_report_svn() {
        let commits = [node("svn:2", &["svn:1"]), node("svn:1", &[])];
        assert_eq!(
            compute_lane_branches(&commits, &[])["svn:1"],
            LaneBranch::Svn
        );
    }

    #[test]
    fn workdir_row_and_commits_outside_graph_are_absent() {
        let commits = [node(WORKDIR_ID, &["m0"]), node("m0", &[])];
        let refs = [r("refs/heads/master", "m0", "branch")];
        let lanes = compute_lane_branches(&commits, &refs);
        assert!(!lanes.contains_key(WORKDIR_ID));
        assert!(!lanes.contains_key("not-in-graph"));
        assert_eq!(lanes["m0"], branch(&["master"]));
    }

    #[test]
    fn empty_graph_gives_empty_map() {
        let none: [crate::graph::test_support::Node; 0] = [];
        assert!(compute_lane_branches(&none, &[]).is_empty());
    }

    #[test]
    fn display_text_for_each_kind() {
        assert_eq!(format_lane_branch(&branch(&["master"])), "master");
        assert_eq!(format_lane_branch(&branch(&["a", "b"])), "a, b");
        assert_eq!(format_lane_branch(&merged(&["master"])), "已合并进 master");
        assert_eq!(
            format_lane_branch(&merged(&["dev", "master"])),
            "已合并进 dev, master"
        );
        assert_eq!(format_lane_branch(&LaneBranch::Svn), "SVN 主线");
        assert_eq!(format_lane_branch(&LaneBranch::None), "无分支");
    }
}
