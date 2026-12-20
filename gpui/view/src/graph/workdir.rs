//! 工作区伪行与空仓库提示。移植自 `src/engine/workdir.ts`，测试对应 `tests/vitest/workdir.test.ts`。

pub use super::owners::WORKDIR_ID;
use jkk_core::engine::graph::CommitNode;

/// worktree 的 HEAD 还没有提交。`git worktree list --porcelain` 对 unborn HEAD 给 40 个 0
/// （`src-tauri/tests/unborn_head.rs` 实测），`open_repo` 给空串，两种都认。
pub fn is_unborn_head(oid: &str) -> bool {
    oid.bytes().all(|b| b == b'0')
}

/// 空仓库的提示。第一句先说现状，第二句说怎么做。
pub const UNBORN_GRAPH_HINT: &str =
    "还没有提交。到左侧 Local Changes 暂存文件并提交，图上就会出现第一个提交。";

/// `unborn_graph_hint` 的输入：当前打开的仓库状态。
#[derive(Debug, Clone, Copy)]
pub struct GraphState<'a> {
    pub path: Option<&'a str>,
    pub loading: bool,
    pub head_hash: &'a str,
    pub commit_count: usize,
}

/// 提交图的空态提示：HEAD 还没有提交且图上一条提交都没有时返回提示。
///
/// 只看「图为空」不够：打开仓库时图在 HEAD 之后才读回来，中间那一下图也是空的，正常仓库会闪一下
/// 这句话。后端只在 HEAD 确实 unborn 时给空 `head_hash`，所以拿它当前提。
/// orphan 分支 HEAD 也是空的，但图上有别的分支，不提示。
pub fn unborn_graph_hint(s: GraphState<'_>) -> Option<&'static str> {
    if s.path.is_none_or(str::is_empty)
        || s.loading
        || !s.head_hash.is_empty()
        || s.commit_count > 0
    {
        return None;
    }
    Some(UNBORN_GRAPH_HINT)
}

/// 在提交列表最前面插入工作区伪行。
///
/// 它是个合成提交，第一父指向 HEAD，于是布局时天然落在 HEAD 那条提交的正上方；
/// `compute_layout` 会把它排除在归属与装箱之外，只让它继承父的车道。
/// 空仓库或游离状态取不到 HEAD 时不插，图上就没有这一行。
pub fn with_workdir_row(mut commits: Vec<CommitNode>, head_hash: Option<&str>) -> Vec<CommitNode> {
    let Some(head) = head_hash.filter(|h| !h.is_empty()) else {
        return commits;
    };
    commits.insert(0, pseudo_commit(WORKDIR_ID, &[head]));
    commits
}

/// 只有 id 与父的提交。工作区伪行用它；测试也用它造 `CommitNode`。
pub(crate) fn pseudo_commit(id: &str, parents: &[&str]) -> CommitNode {
    CommitNode {
        id: id.to_string(),
        parents: parents.iter().map(|p| p.to_string()).collect(),
        author: String::new(),
        time: 0,
        author_time: None,
        message: String::new(),
        baseline_rev: None,
        baseline_floor: None,
        baseline_newer: None,
        baseline_gone: None,
        delivered_rev: None,
        local_only: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::layout::{compute_layout, LayoutNode};
    use crate::graph::paths::compute_paths;
    use crate::graph::test_support::r;
    use jkk_core::engine::refs::RefPointer;
    use std::collections::HashMap;

    fn commits() -> Vec<CommitNode> {
        vec![
            pseudo_commit("f1", &["m1"]),
            pseudo_commit("m1", &["m0"]),
            pseudo_commit("m0", &[]),
        ]
    }
    fn refs() -> Vec<RefPointer> {
        vec![
            r("refs/heads/master", "m1", "branch"),
            r("refs/heads/feature", "f1", "branch"),
        ]
    }
    fn ids(c: &[CommitNode]) -> Vec<(&str, &[String])> {
        c.iter()
            .map(|c| (c.id.as_str(), c.parents.as_slice()))
            .collect()
    }
    fn lane_by_id(rows: &[LayoutNode]) -> HashMap<&str, usize> {
        rows.iter().map(|r| (r.id.as_str(), r.lane)).collect()
    }
    fn real_lanes(rows: &[LayoutNode]) -> HashMap<&str, usize> {
        rows.iter()
            .filter(|r| r.id != WORKDIR_ID)
            .map(|r| (r.id.as_str(), r.lane))
            .collect()
    }

    // ---- withWorkdirRow ----

    #[test]
    fn inserts_pseudo_row_first_with_head_as_parent() {
        let out = with_workdir_row(commits(), Some("m1"));
        assert_eq!(out[0].id, WORKDIR_ID);
        assert_eq!(out[0].parents, ["m1"]);
        assert_eq!(ids(&out[1..]), ids(&commits()));
    }

    #[test]
    fn no_head_no_pseudo_row() {
        assert_eq!(ids(&with_workdir_row(commits(), None)), ids(&commits()));
    }

    // ---- 工作区伪行的布局 ----

    #[test]
    fn pseudo_row_takes_head_commit_lane() {
        let rows = compute_layout(&with_workdir_row(commits(), Some("f1")), &refs());
        let l = lane_by_id(&rows);
        assert_eq!(l[WORKDIR_ID], l["f1"]);
    }

    #[test]
    fn pseudo_row_stays_on_lane_0_when_head_is_master() {
        // 若让伪行参与装箱，它会退化成只占一行的独立 owner 被丢到 lane 1
        let rows = compute_layout(&with_workdir_row(commits(), Some("m1")), &refs());
        assert_eq!(lane_by_id(&rows)[WORKDIR_ID], 0);
    }

    #[test]
    fn pseudo_row_changes_no_real_commit_lane() {
        let without = compute_layout(&commits(), &refs());
        let with = compute_layout(&with_workdir_row(commits(), Some("f1")), &refs());
        assert_eq!(real_lanes(&with), real_lanes(&without));
    }

    #[test]
    fn head_position_changes_no_real_commit_lane() {
        let on_master = compute_layout(&with_workdir_row(commits(), Some("m1")), &refs());
        let on_feature = compute_layout(&with_workdir_row(commits(), Some("f1")), &refs());
        assert_eq!(real_lanes(&on_feature), real_lanes(&on_master));
    }

    // ---- 虚线标记 ----

    #[test]
    fn only_the_pseudo_row_segment_is_dashed() {
        let rows = compute_layout(&with_workdir_row(commits(), Some("f1")), &refs());
        let all: Vec<_> = compute_paths(&rows, 28.0, 20.0)
            .into_iter()
            .flat_map(|p| p.segments)
            .collect();
        assert_eq!(all.iter().filter(|s| s.dashed).count(), 1);
        assert!(all.iter().any(|s| !s.dashed));
    }

    #[test]
    fn no_pseudo_row_no_dashes() {
        let rows = compute_layout(&commits(), &refs());
        assert!(!compute_paths(&rows, 28.0, 20.0)
            .iter()
            .flat_map(|p| &p.segments)
            .any(|s| s.dashed));
    }

    // ---- isUnbornHead ----

    #[test]
    fn forty_zeros_or_empty_is_unborn() {
        assert!(is_unborn_head(&"0".repeat(40)));
        assert!(is_unborn_head(""));
    }

    #[test]
    fn normal_oid_starting_with_zeros_is_not_unborn() {
        assert!(!is_unborn_head(&format!("000{}", "a".repeat(37))));
    }

    // ---- unbornGraphHint ----

    const OPENED: GraphState<'static> = GraphState {
        path: Some("D:/repo"),
        loading: false,
        head_hash: "",
        commit_count: 0,
    };

    #[test]
    fn opened_unborn_empty_graph_gives_hint() {
        assert_eq!(unborn_graph_hint(OPENED), Some(UNBORN_GRAPH_HINT));
    }

    #[test]
    fn head_has_commit_gives_no_hint() {
        let head = "a".repeat(40);
        let s = GraphState {
            head_hash: &head,
            ..OPENED
        };
        assert_eq!(unborn_graph_hint(s), None);
    }

    #[test]
    fn orphan_branch_with_other_commits_gives_no_hint() {
        let s = GraphState {
            commit_count: 3,
            ..OPENED
        };
        assert_eq!(unborn_graph_hint(s), None);
    }

    #[test]
    fn loading_or_no_repo_gives_no_hint() {
        let loading = GraphState {
            loading: true,
            ..OPENED
        };
        let no_repo = GraphState {
            path: None,
            ..OPENED
        };
        assert_eq!(unborn_graph_hint(loading), None);
        assert_eq!(unborn_graph_hint(no_repo), None);
        // TS 版是 `!s.path`：空串同样算没打开
        let empty_path = GraphState {
            path: Some(""),
            ..OPENED
        };
        assert_eq!(unborn_graph_hint(empty_path), None);
    }
}
