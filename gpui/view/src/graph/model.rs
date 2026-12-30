//! 提交图的显示模型：一次读图之后，渲染每一帧要用的东西都在这里算好。
//!
//! 对应 Tauri 版 `src/components/GraphView.tsx` 与 `src/engine/svgRenderer.tsx` 里不涉及 DOM 的那部分
//! （伪行、HEAD、圆点形状、可见行范围）。不依赖 gpui，可以直接单测。

use super::lane_branch::{compute_lane_branches, LaneBranch};
use super::layout::{compute_layout, LayoutNode};
use super::owners::WORKDIR_ID;
use super::paths::{compute_paths, LanePath};
use super::standing::{OnDisk, Reaches, Standing};
use super::svn::{mixed_baseline_label, splice, SvnNode};
use super::workdir::with_workdir_row;
use jkk_core::engine::graph::{CommitNode, GraphData};
use jkk_core::engine::refs::RefPointer;
use jkk_core::engine::svn_config::BASELINE_BRANCH;
use jkk_core::engine::svn_log::LogPage;
use jkk_core::engine::svn_sync::SyncStatus;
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
    /// HEAD 在图上的那一行；空仓库或读不到时为 None。检出在 SVN 基线上时是 `svn:N`，
    /// 要真正的提交号用 `head_commit`
    pub head: Option<String>,
    pub head_commit: Option<String>,
    /// SVN 混合仓库里才有：节点 id → 它的 revision、基线、收进去的本地提交
    pub svn: HashMap<String, SvnNode>,
    hybrid: bool,
    /// 当前分支和基线各收到哪个 revision；说不清时为 None
    reaches: Option<Reaches>,
    /// 见 `Spliced::baselines`
    baselines: HashMap<String, String>,
    /// 见 `Spliced::missing`
    pub svn_missing: Option<u64>,
    /// 用到的车道数（最大车道号 + 1，没有行时为 0）
    pub lane_count: usize,
    /// 提交 → 它所在车道的分支。对全图算一次，点提交时只查表
    pub lane_branches: HashMap<String, LaneBranch>,
    /// 提交 → `refs` 里指向它的下标（保持输入顺序）
    refs_at: HashMap<String, Vec<usize>>,
}

impl GraphModel {
    pub fn build(data: GraphData) -> Self {
        let head = head_of(&data.refs);
        Self::lay_out(data, head, None)
    }

    /// SVN 混合仓库：先把 SVN 历史接进来。`top`：一条混合基线里记的最新 revision。
    pub fn build_hybrid(
        data: GraphData,
        page: &LogPage,
        top: &dyn Fn(&str) -> Option<u64>,
    ) -> Self {
        let head_commit = head_of(&data.refs);
        // 接合会把基线从图上拿掉，要先算
        let base = data
            .refs
            .iter()
            .find(|r| r.name.strip_prefix("refs/heads/") == Some(BASELINE_BRANCH));
        let reaches = head_commit
            .as_ref()
            .zip(base)
            .and_then(|(head, base)| Reaches::find(&data.commits, head, &base.hash, top));
        let mut spliced = splice(&page.revs, data);
        let last = page.revs.last().filter(|_| page.complete);
        if let Some(node) = last.and_then(|r| spliced.nodes.get_mut(&format!("svn:{}", r.rev))) {
            node.first = true;
        }
        let data = GraphData {
            commits: spliced.commits,
            refs: spliced.refs,
        };
        let mut model = Self::lay_out(data, head_commit, Some(spliced.nodes));
        model.svn_missing = spliced.missing;
        model.baselines = spliced.baselines;
        model.reaches = reaches;
        model
    }

    fn lay_out(
        data: GraphData,
        head_commit: Option<String>,
        svn: Option<HashMap<String, SvnNode>>,
    ) -> Self {
        let head = head_of(&data.refs);
        let GraphData { commits, refs } = data;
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
            head_commit,
            hybrid: svn.is_some(),
            baselines: HashMap::new(),
            reaches: None,
            svn_missing: None,
            svn: svn.unwrap_or_default(),
            lane_count,
            lane_branches,
            refs_at,
        }
    }

    /// 这一行是混合基线时的标注。普通仓库里带这种标记的提交不是这个仓库的基线。
    pub fn mixed_label(&self, row: usize) -> Option<String> {
        let commit = self.commits.get(row).filter(|_| self.hybrid)?;
        mixed_baseline_label(commit)
    }

    /// 这一行的 revision 当前分支有没有。不是 SVN 节点的一律算有。
    pub fn standing(
        &self,
        row: usize,
        status: Option<&SyncStatus>,
        disk: Option<OnDisk>,
    ) -> Standing {
        let node = self.commits.get(row).and_then(|c| self.svn.get(&c.id));
        match (node, &self.reaches) {
            (Some(node), Some(reaches)) => reaches.of(node.rev, status, disk),
            _ => Standing::Here,
        }
    }

    /// SVN 混合仓库：历史接过 SVN 的，底下可以往前翻页。
    pub fn is_hybrid(&self) -> bool {
        self.hybrid
    }

    /// 这个提交在第几行。基线提交自己不在图上，算它对应的 SVN 节点。
    pub fn row_of(&self, id: &str) -> Option<usize> {
        let find = |id: &str| self.commits.iter().position(|c| c.id == id);
        find(id).or_else(|| find(self.baselines.get(id)?))
    }

    /// 收进某个 SVN 节点、不在图上的本地提交，和收着它的那个节点的 id。
    pub fn delivered(&self, id: &str) -> Option<(&CommitNode, &str)> {
        self.svn.iter().find_map(|(owner, node)| {
            let commit = node.delivered.iter().find(|c| c.id == id)?;
            Some((commit, owner.as_str()))
        })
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

/// 后端给 HEAD 一条 kind = "head" 的记录；游离 HEAD 时也有。
fn head_of(refs: &[RefPointer]) -> Option<String> {
    let head = refs.iter().find(|r| r.kind == "head")?;
    Some(head.hash.clone()).filter(|h| !h.is_empty())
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
    use crate::graph::svn::Gap;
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

    /// w → B2(r2) → mine → B1(r1)，HEAD 检出在基线 B2 上。
    fn hybrid_data() -> GraphData {
        let mut d = data(
            &[
                ("w", &["B2"]),
                ("B2", &["mine"]),
                ("mine", &["B1"]),
                ("B1", &[]),
            ],
            vec![
                r("HEAD", "B2", "head"),
                r("refs/heads/svn/base", "B2", "branch"),
                r("refs/heads/w", "w", "branch"),
            ],
        );
        d.commits[1].baseline_rev = Some(2);
        d.commits[3].baseline_rev = Some(1);
        d
    }

    fn rev(rev: u64) -> jkk_core::engine::svn_log_cache::CachedRev {
        jkk_core::engine::svn_log_cache::CachedRev {
            rev,
            author: String::new(),
            date: String::new(),
            message: String::new(),
        }
    }

    #[test]
    fn head_on_an_svn_baseline_shows_on_the_revision_but_keeps_its_commit() {
        let mut page = LogPage {
            revs: vec![rev(2), rev(1)],
            complete: false,
        };
        let build = |page: &LogPage| GraphModel::build_hybrid(hybrid_data(), page, &|_| None);
        let m = build(&page);
        assert_eq!(m.head.as_deref(), Some("svn:2"));
        assert_eq!(m.head_commit.as_deref(), Some("B2"));
        let row = m.commits.iter().position(|c| c.id == "svn:2").unwrap();
        assert!(m.is_head(row) && !m.is_detached_head(row));
        assert_eq!(m.node_shape(row), NodeShape::Svn { head: true });
        assert_eq!(m.pill_refs(row).count(), 1);
        let (mine, owner) = m.delivered("mine").unwrap();
        assert_eq!((mine.id.as_str(), owner), ("mine", "svn:2"));
        assert!(m.delivered("w").is_none());
        assert_eq!(m.row_of("B2"), Some(row));
        assert_eq!(m.row_of("mine"), None);
        assert_eq!(m.svn["svn:1"].gap(), Some(Gap::Previous));
        // 历史到头了：没有前一个，不是还没加载
        page.complete = true;
        let m = build(&page);
        assert_eq!(m.svn["svn:1"].gap(), Some(Gap::First));
        assert_eq!(m.svn["svn:2"].gap(), None);
    }

    /// 从 git-svn 迁来的普通仓库满是基线标记，不能动它的历史。
    #[test]
    fn a_plain_repo_with_svn_trailers_is_left_alone() {
        let mut d = hybrid_data();
        d.commits[0].baseline_floor = Some(1);
        let m = GraphModel::build(d);
        assert_eq!(m.len(), 5);
        assert!(m.svn.is_empty());
        assert_eq!(m.mixed_label(1), None);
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
