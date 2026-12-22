//! 提交图的显示模型：一次读图之后，渲染每一帧要用的东西都在这里算好。
//!
//! 对应 Tauri 版 `src/components/GraphView.tsx` 与 `src/engine/svgRenderer.tsx` 里不涉及 DOM 的那部分
//! （伪行、HEAD、圆点形状、可见行范围）。不依赖 gpui，可以直接单测。

use super::lane_branch::{compute_lane_branches, LaneBranch};
use super::layout::{compute_layout, LayoutNode};
use super::owners::WORKDIR_ID;
use super::paths::{compute_paths, LanePath};
use super::workdir::with_workdir_row;
use jkk_core::engine::graph::{CommitNode, GraphData};
use jkk_core::engine::refs::RefPointer;
use std::collections::HashMap;
use std::ops::Range;

/// 行高与车道宽，与 Tauri 版 `GraphView.tsx` 的 `ROW_HEIGHT` / `LANE_WIDTH` 相同。
pub const ROW_HEIGHT: f32 = 28.0;
pub const LANE_WIDTH: f32 = 20.0;
/// 可见范围上下各多画几行，滚动时边缘不闪空白（Tauri 版 `OVERSCAN`）。
pub const OVERSCAN: usize = 5;

/// 提交圆点的画法，对应 `svgRenderer.tsx` 的 `renderNode`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeShape {
    /// 工作区伪行：空心虚线圆
    Workdir,
    /// 合并提交：空心环。被并入的分支常和主干同色，光看线分不出哪一行是合并
    Merge { head: bool },
    /// SVN 节点：菱形，与本地提交能做的事不同，点之前就该分得出
    Svn { head: bool },
    /// 普通提交：实心圆
    Commit { head: bool },
}

pub struct GraphModel {
    /// 含工作区伪行（有 HEAD 时在第 0 行）
    pub commits: Vec<CommitNode>,
    pub rows: Vec<LayoutNode>,
    pub paths: Vec<LanePath>,
    pub refs: Vec<RefPointer>,
    /// HEAD 指向的提交；空仓库或读不到时为 None
    pub head: Option<String>,
    /// 用到的车道数（最大车道号 + 1，没有行时为 0）
    pub lane_count: usize,
    /// 提交 → 它所在车道的分支。对全图算一次，点提交时只查表
    pub lane_branches: HashMap<String, LaneBranch>,
    /// 提交 → `refs` 里指向它的下标（保持输入顺序）
    refs_at: HashMap<String, Vec<usize>>,
}

impl GraphModel {
    pub fn build(data: GraphData) -> Self {
        let GraphData { commits, refs } = data;
        // 后端给 HEAD 一条 kind = "head" 的记录；游离 HEAD 时也有
        let head = refs
            .iter()
            .find(|r| r.kind == "head")
            .map(|r| r.hash.clone())
            .filter(|h| !h.is_empty());
        let commits = with_workdir_row(commits, head.as_deref());
        let rows = compute_layout(&commits, &refs);
        let paths = compute_paths(&rows, ROW_HEIGHT, LANE_WIDTH);
        let lane_branches = compute_lane_branches(&commits, &refs);
        let lane_count = rows.iter().map(|r| r.lane + 1).max().unwrap_or(0);
        let mut refs_at: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, r) in refs.iter().enumerate() {
            refs_at.entry(r.hash.clone()).or_default().push(i);
        }
        GraphModel {
            commits,
            rows,
            paths,
            refs,
            head,
            lane_count,
            lane_branches,
            refs_at,
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 指向这一行提交的 ref（含 kind = "head" 那条），按后端给的顺序。
    pub fn refs_at(&self, row: usize) -> impl Iterator<Item = &RefPointer> + Clone {
        let ids = self
            .commits
            .get(row)
            .and_then(|c| self.refs_at.get(&c.id))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        ids.iter().filter_map(|&i| self.refs.get(i))
    }

    /// 做成标签的 ref：HEAD 那条伪 ref 不做——整行加粗已经表达了「当前在这里」。
    pub fn pill_refs(&self, row: usize) -> impl Iterator<Item = &RefPointer> + Clone {
        self.refs_at(row).filter(|r| r.kind != "head")
    }

    /// HEAD 所在的提交（伪行不算）：整行加粗、圆点加大。
    pub fn is_head(&self, row: usize) -> bool {
        match (self.commits.get(row), &self.head) {
            (Some(c), Some(h)) => c.id != WORKDIR_ID && &c.id == h,
            _ => false,
        }
    }

    /// 游离 HEAD：HEAD 落在这一行、但这一行没有本地分支。这时才需要一个显式的 HEAD 标签。
    pub fn is_detached_head(&self, row: usize) -> bool {
        let mut refs = self.refs_at(row);
        refs.clone().any(|r| r.kind == "head") && !refs.any(|r| r.kind == "branch")
    }

    pub fn node_shape(&self, row: usize) -> NodeShape {
        let Some(c) = self.commits.get(row) else {
            return NodeShape::Commit { head: false };
        };
        if c.id == WORKDIR_ID {
            return NodeShape::Workdir;
        }
        let head = self.is_head(row);
        if c.parents.len() > 1 {
            NodeShape::Merge { head }
        } else if c.id.starts_with("svn:") {
            NodeShape::Svn { head }
        } else {
            NodeShape::Commit { head }
        }
    }

    /// 视口内（含 overscan）的行。`scroll_top` 是内容向上滚过的像素数（≥ 0）。
    pub fn visible_rows(&self, scroll_top: f32, viewport_height: f32) -> Range<usize> {
        visible_rows(self.len(), scroll_top, viewport_height)
    }
}

/// 视口内（含 overscan）的行，与 Tauri 版 `GraphView.tsx` 的 `startIndex` / `endIndex` 同一算法。
pub fn visible_rows(len: usize, scroll_top: f32, viewport_height: f32) -> Range<usize> {
    if len == 0 {
        return 0..0;
    }
    let top = scroll_top.max(0.0);
    let first = (top / ROW_HEIGHT).floor() as usize;
    let last = ((top + viewport_height.max(0.0)) / ROW_HEIGHT).floor() as usize;
    let start = first.saturating_sub(OVERSCAN).min(len);
    let end = (last + OVERSCAN + 1).min(len);
    start..end.max(start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::test_support::r;
    use crate::graph::workdir::pseudo_commit;

    fn data(commits: &[(&str, &[&str])], refs: Vec<RefPointer>) -> GraphData {
        GraphData {
            commits: commits.iter().map(|(id, p)| pseudo_commit(id, p)).collect(),
            refs,
        }
    }

    /// master 上 m0 ← m1 ← M（合并 f1），feature 在 f1；HEAD 在 M。
    fn sample() -> GraphModel {
        GraphModel::build(data(
            &[
                ("M", &["m1", "f1"]),
                ("f1", &["m0"]),
                ("m1", &["m0"]),
                ("m0", &[]),
            ],
            vec![
                r("HEAD", "M", "head"),
                r("refs/heads/master", "M", "branch"),
                r("refs/remotes/origin/master", "M", "remote"),
                r("refs/heads/feature", "f1", "branch"),
                r("refs/tags/v1", "m0", "tag"),
            ],
        ))
    }

    #[test]
    fn workdir_row_is_first_when_head_exists() {
        let m = sample();
        assert_eq!(m.commits[0].id, WORKDIR_ID);
        assert_eq!(m.len(), 5);
        assert_eq!(m.head.as_deref(), Some("M"));
        assert_eq!(m.node_shape(0), NodeShape::Workdir);
    }

    #[test]
    fn no_head_means_no_workdir_row() {
        let m = GraphModel::build(data(
            &[("a", &[])],
            vec![r("refs/heads/master", "a", "branch")],
        ));
        assert_eq!(m.len(), 1);
        assert_eq!(m.head, None);
    }

    #[test]
    fn empty_repo_builds_an_empty_model() {
        let m = GraphModel::build(GraphData {
            commits: Vec::new(),
            refs: Vec::new(),
        });
        assert!(m.is_empty());
        assert_eq!(m.lane_count, 0);
        assert_eq!(m.visible_rows(0.0, 800.0), 0..0);
    }

    #[test]
    fn shapes_follow_the_svg_renderer() {
        let m = sample();
        assert_eq!(m.node_shape(1), NodeShape::Merge { head: true });
        assert_eq!(m.node_shape(2), NodeShape::Commit { head: false });
        let svn = GraphModel::build(data(&[("svn:2", &["svn:1"]), ("svn:1", &[])], vec![]));
        assert_eq!(svn.node_shape(0), NodeShape::Svn { head: false });
    }

    #[test]
    fn head_row_is_the_head_commit_not_the_workdir_row() {
        let m = sample();
        assert!(!m.is_head(0));
        assert!(m.is_head(1));
        assert!(!m.is_head(2));
    }

    #[test]
    fn pills_skip_the_head_pseudo_ref() {
        let m = sample();
        let names: Vec<&str> = m.pill_refs(1).map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["refs/heads/master", "refs/remotes/origin/master"]);
        assert_eq!(m.refs_at(1).count(), 3);
        assert_eq!(m.pill_refs(0).count(), 0);
    }

    #[test]
    fn detached_head_only_when_no_local_branch_on_that_row() {
        let m = sample();
        assert!(!m.is_detached_head(1));
        let detached = GraphModel::build(data(
            &[("d1", &["m0"]), ("m0", &[])],
            vec![
                r("HEAD", "d1", "head"),
                r("refs/heads/master", "m0", "branch"),
            ],
        ));
        assert!(detached.is_detached_head(1));
        assert!(!detached.is_detached_head(2));
    }

    #[test]
    fn lane_count_is_max_lane_plus_one() {
        let m = sample();
        let max = m.rows.iter().map(|r| r.lane).max().unwrap();
        assert_eq!(m.lane_count, max + 1);
        assert!(m.lane_count >= 2);
    }

    // ---- visible_rows（GraphView.tsx 的 startIndex / endIndex）----

    #[test]
    fn visible_rows_add_overscan_on_both_sides() {
        // 滚过 10 行、视口 5 行高：可见 10..=15，前后各多 5 行
        assert_eq!(
            visible_rows(100, 10.0 * ROW_HEIGHT, 5.0 * ROW_HEIGHT),
            5..21
        );
    }

    #[test]
    fn visible_rows_clamp_to_the_list() {
        assert_eq!(visible_rows(3, 0.0, 1000.0), 0..3);
        assert_eq!(visible_rows(100, 0.0, 0.0), 0..6);
        // 滚过头（列表缩短后旧的偏移还在）也不越界
        assert_eq!(visible_rows(10, 10_000.0, 500.0), 10..10);
        assert_eq!(visible_rows(10, -50.0, 28.0), 0..7);
    }
}
