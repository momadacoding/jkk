//! 分支线的线段与颜色。移植自 `src/engine/paths.ts`，测试对应 `tests/vitest/paths.test.ts`。
//!
//! 坐标是整条历史里的绝对像素（行号 × 行高），渲染时再按视口条带裁剪、平移。

use super::layout::LayoutNode;
use super::owners::WORKDIR_ID;
use std::collections::HashMap;

/// 按 lane 分配的高区分度调色板（0xRRGGBB），12 色循环。与 TS 版逐色相同。
pub const LANE_PALETTE: [u32; 12] = [
    0x4fc3f7, 0x81c784, 0xffb74d, 0xba68c8, 0xe57373, 0x64b5f6, 0xfff176, 0x4db6ac, 0xff8a65,
    0x90a4ae, 0xa1887f, 0x7986cb,
];

/// lane 的确定性颜色：只由 lane 决定，与计算顺序、视口无关。
pub fn lane_color(lane: usize) -> u32 {
    LANE_PALETTE[lane % LANE_PALETTE.len()]
}

/// 车道色加透明度（0xRRGGBBAA），给 ref 标签作底色：标签底色跟着车道走，
/// 眼睛才能把「这个分支名」和「图上哪条线」连起来。`alpha` 取 0..=1。
pub fn lane_tint(color: u32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    ((color & 0xff_ffff) << 8) | a
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathSegment {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    /// 跨车道（要拐弯）
    pub curve: bool,
    /// 圆角拐在上端还是下端。线段笔直地待在它自己所属的车道里，只在另一端拐一次：
    /// 第一父的线属于子节点车道，竖到父那行再拐（false）；第二父的线属于父节点车道，
    /// 先从子节点横出去再竖下去（true）。
    pub corner_at_top: bool,
    /// 工作区伪行连到 HEAD 的那条线画成虚线，与真实提交边区分。
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LanePath {
    /// `lane-<N>`
    pub id: String,
    pub lane: usize,
    pub color: u32,
    pub segments: Vec<PathSegment>,
}

/// 为整组行计算分支线。
///
/// 必须传入完整的 rows（整条历史），不能传可见切片：父提交在视口外时线段仍然要生成，
/// 渲染阶段再按条带过滤。lane 的输出顺序是第一次出现的顺序。
pub fn compute_paths(rows: &[LayoutNode], row_height: f32, lane_width: f32) -> Vec<LanePath> {
    let by_hash: HashMap<&str, &LayoutNode> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut paths: Vec<LanePath> = Vec::new();
    let mut index_of_lane: HashMap<usize, usize> = HashMap::new();
    let centre_x = |lane: usize| lane as f32 * lane_width + lane_width / 2.0;
    let centre_y = |row: usize| row as f32 * row_height + row_height / 2.0;

    for node in rows {
        let x = centre_x(node.lane);
        let y = centre_y(node.row);
        for parent in &node.parents {
            // 数据缺失（历史被截断）时画不了
            let Some(parent_node) = by_hash.get(parent.hash.as_str()) else {
                continue;
            };
            // 必须用父提交实际落到的 lane，而不是 parent.lane 的预留值，否则会画出接不上圆点的悬空竖线
            let px = centre_x(parent_node.lane);
            let py = centre_y(parent_node.row);
            // 第一父的线归子节点的 lane；其余父是被并入的分支，线归父所在的 lane
            let lane = if parent.is_main {
                node.lane
            } else {
                parent_node.lane
            };
            let idx = *index_of_lane.entry(lane).or_insert_with(|| {
                paths.push(LanePath {
                    id: format!("lane-{lane}"),
                    lane,
                    color: lane_color(lane),
                    segments: Vec::new(),
                });
                paths.len() - 1
            });
            paths[idx].segments.push(PathSegment {
                x1: x,
                y1: y,
                x2: px,
                y2: py,
                curve: parent_node.lane != node.lane,
                corner_at_top: !parent.is_main,
                dashed: node.id == WORKDIR_ID,
            });
        }
    }
    paths
}

/// 只保留与视口条带 `[top, bottom]` 相交的线段；没有线段剩下的 lane 整条去掉。
///
/// 线段只要和条带有交集就保留——父提交在条带下方时线段跨越边界，由画布边界裁掉，
/// 视觉上「延伸到边缘」而不是断头。
pub fn filter_paths_to_band(paths: &[LanePath], top: f32, bottom: f32) -> Vec<LanePath> {
    paths
        .iter()
        .filter_map(|p| {
            let segments: Vec<PathSegment> = p
                .segments
                .iter()
                .filter(|s| s.y1.max(s.y2) >= top && s.y1.min(s.y2) <= bottom)
                .cloned()
                .collect();
            (!segments.is_empty()).then(|| LanePath {
                segments,
                ..p.clone()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::layout::compute_layout;
    use crate::graph::test_support::node;
    use std::collections::HashSet;

    fn seg(x1: f32, y1: f32, x2: f32, y2: f32) -> PathSegment {
        PathSegment {
            x1,
            y1,
            x2,
            y2,
            curve: false,
            corner_at_top: false,
            dashed: false,
        }
    }

    fn path(id: &str, segments: Vec<PathSegment>) -> LanePath {
        LanePath {
            id: id.to_string(),
            lane: 0,
            color: 0xffffff,
            segments,
        }
    }

    #[test]
    fn creates_one_segment_per_parent_link() {
        let rows = compute_layout(&[node("c2", &["c1"]), node("c1", &[])], &[]);
        let paths = compute_paths(&rows, 28.0, 20.0);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].segments.len(), 1);
    }

    #[test]
    fn uses_different_paths_for_merge_lanes() {
        let commits = [
            node("c4", &["c3", "c2"]),
            node("c3", &["c1"]),
            node("c2", &["c1"]),
            node("c1", &[]),
        ];
        let paths = compute_paths(&compute_layout(&commits, &[]), 28.0, 20.0);
        assert!(paths.iter().any(|p| p.segments.iter().any(|s| s.curve)));
    }

    #[test]
    fn colors_are_stable_per_lane_across_input_slices() {
        let commits = [
            node("c4", &["c3", "c2"]),
            node("c3", &["c1"]),
            node("c2", &["c1"]),
            node("c1", &[]),
        ];
        let all_rows = compute_layout(&commits, &[]);
        let full = compute_paths(&all_rows, 28.0, 20.0);
        // 切片只含 lane-1（c2→c1）。按插入顺序取色的旧实现会把它画成 PALETTE[0]
        let slice = compute_paths(&all_rows[2..4], 28.0, 20.0);
        let full_lane1 = full.iter().find(|p| p.id == "lane-1").unwrap();
        let slice_lane1 = slice.iter().find(|p| p.id == "lane-1").unwrap();
        assert_eq!(slice_lane1.color, full_lane1.color);
        assert_eq!(slice_lane1.color, lane_color(1));
        assert_eq!(full_lane1.color, LANE_PALETTE[1 % LANE_PALETTE.len()]);
    }

    #[test]
    fn keeps_segments_for_parents_far_below_the_band() {
        // 100 个提交的线性链 → 99 条线段，一条都不能丢
        let commits: Vec<_> = (0..100i32)
            .map(|i| {
                let id = format!("c{}", 99 - i);
                let parent = format!("c{}", 98 - i);
                if i == 99 {
                    node(&id, &[])
                } else {
                    node(&id, &[parent.as_str()])
                }
            })
            .collect();
        let paths = compute_paths(&compute_layout(&commits, &[]), 28.0, 20.0);
        let lane0 = paths.iter().find(|p| p.id == "lane-0").unwrap();
        assert_eq!(lane0.segments.len(), 99);
    }

    #[test]
    fn connects_every_segment_to_where_its_parent_actually_sits() {
        let commits = [
            node("merge", &["c1", "c3"]),
            node("c3", &["c2"]),
            node("c2", &["c1"]),
            node("c1", &[]),
        ];
        let rows = compute_layout(&commits, &[]);
        let by_id: HashMap<&str, &LayoutNode> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let paths = compute_paths(&rows, 28.0, 20.0);
        let centre = |lane: usize| lane as f32 * 20.0 + 10.0;
        let mid_y = |row: usize| row as f32 * 28.0 + 14.0;
        let key = |x: f32, y: f32| format!("{x},{y}");

        let endpoints: Vec<String> = paths
            .iter()
            .flat_map(|p| p.segments.iter())
            .map(|s| format!("{}->{}", key(s.x1, s.y1), key(s.x2, s.y2)))
            .collect();
        // c2 → c1 必须真的落在 c1 的圆点上
        let expected = format!(
            "{}->{}",
            key(centre(by_id["c2"].lane), mid_y(by_id["c2"].row)),
            key(centre(by_id["c1"].lane), mid_y(by_id["c1"].row))
        );
        assert!(endpoints.contains(&expected));

        // 每条线段的两端都必须正好是某个提交圆点的位置
        let dots: HashSet<String> = rows
            .iter()
            .map(|r| key(centre(r.lane), mid_y(r.row)))
            .collect();
        for s in paths.iter().flat_map(|p| p.segments.iter()) {
            assert!(dots.contains(&key(s.x1, s.y1)));
            assert!(dots.contains(&key(s.x2, s.y2)));
        }
    }

    #[test]
    fn drops_segments_whose_parent_commit_is_missing_from_input() {
        let rows = compute_layout(&[node("c2", &["missing"])], &[]);
        assert!(compute_paths(&rows, 28.0, 20.0).is_empty());
    }

    #[test]
    fn first_parent_corner_at_bottom_merge_second_parent_corner_at_top() {
        let commits = [
            node("merge", &["m1", "b1"]),
            node("b1", &["m0"]),
            node("m1", &["m0"]),
            node("m0", &[]),
        ];
        let rows = compute_layout(&commits, &[]);
        let by_id: HashMap<&str, &LayoutNode> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let segs: Vec<PathSegment> = compute_paths(&rows, 28.0, 20.0)
            .into_iter()
            .flat_map(|p| p.segments)
            .collect();
        let at = |id: &str| {
            (
                by_id[id].lane as f32 * 20.0 + 10.0,
                by_id[id].row as f32 * 28.0 + 14.0,
            )
        };
        let find = |from: &str, to: &str| {
            let (a, b) = (at(from), at(to));
            segs.iter()
                .find(|s| s.x1 == a.0 && s.y1 == a.1 && s.x2 == b.0 && s.y2 == b.1)
                .cloned()
        };

        let second = find("merge", "b1").unwrap();
        assert!(second.curve);
        assert!(second.corner_at_top);

        let first = find("merge", "m1").unwrap();
        assert!(!first.corner_at_top);
    }

    #[test]
    fn cross_lane_first_parent_edge_puts_corner_at_bottom() {
        let commits = [node("tip", &["m1"]), node("side", &["m1"]), node("m1", &[])];
        let rows = compute_layout(&commits, &[]);
        let by_id: HashMap<&str, &LayoutNode> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let seg = compute_paths(&rows, 28.0, 20.0)
            .into_iter()
            .flat_map(|p| p.segments)
            .find(|s| {
                s.x1 == by_id["side"].lane as f32 * 20.0 + 10.0
                    && s.x2 == by_id["m1"].lane as f32 * 20.0 + 10.0
                    && s.curve
            })
            .unwrap();
        assert!(!seg.corner_at_top);
    }

    // ---- laneTint（TS 版输出 CSS rgba 字符串，这里输出 0xRRGGBBAA）----

    #[test]
    fn tint_keeps_lane_rgb_and_adds_alpha() {
        assert_eq!(lane_tint(0x4fc3f7, 0.22), 0x4fc3_f738);
    }

    #[test]
    fn tint_is_well_formed_for_the_whole_palette() {
        // TS 版断言「不产生 NaN」；这里同一个意图：每个车道色都原样保留 RGB、alpha 落在 0..=255
        for lane in 0..LANE_PALETTE.len() {
            let t = lane_tint(lane_color(lane), 0.22);
            assert_eq!(t >> 8, lane_color(lane));
            assert_eq!(t & 0xff, 56);
        }
    }

    #[test]
    fn tint_rgb_matches_lane_line_color() {
        // 取值若和 lane_color 脱钩，标签底色就成了无意义的装饰
        assert_eq!(lane_tint(lane_color(1), 1.0) >> 8, lane_color(1));
        assert_eq!(lane_color(1), 0x81c784);
    }

    // ---- filterPathsToBand ----

    #[test]
    fn keeps_segments_spanning_the_band_boundary() {
        let paths = [path("lane-0", vec![seg(10.0, 500.0, 10.0, 3000.0)])];
        assert_eq!(
            filter_paths_to_band(&paths, 560.0, 1120.0)[0]
                .segments
                .len(),
            1
        );
    }

    #[test]
    fn drops_segments_fully_above_or_below_the_band() {
        let paths = [path(
            "lane-0",
            vec![seg(0.0, 100.0, 0.0, 200.0), seg(0.0, 5000.0, 0.0, 6000.0)],
        )];
        assert!(filter_paths_to_band(&paths, 560.0, 1120.0).is_empty());
    }

    #[test]
    fn drops_lanes_that_have_no_visible_segments_left() {
        let paths = [
            path("lane-0", vec![seg(0.0, 100.0, 0.0, 200.0)]),
            path("lane-1", vec![seg(0.0, 600.0, 0.0, 700.0)]),
        ];
        let out = filter_paths_to_band(&paths, 560.0, 1120.0);
        assert_eq!(
            out.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["lane-1"]
        );
    }
}
