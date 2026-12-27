//! 分支线的线段与颜色。移植自 `src/engine/paths.ts`，测试对应 `tests/vitest/paths.test.ts`。
//!
//! 坐标是整条历史里的绝对像素（行号 × 行高），渲染时再按视口条带裁剪、平移。

use super::layout::LayoutNode;
use super::owners::WORKDIR_ID;
use std::collections::HashMap;

/// 按 lane 分配的调色板（0xRRGGBB），8 色循环，亮度相近，哪条线都不比别的抢眼。
/// 与 TS 版不同色：GPUI 版照 2026-12-27 定稿的新界面，布局算法仍两边一致。
pub const LANE_PALETTE: [u32; 8] = [
    0x56c2f5, 0xf79083, 0xe2b851, 0xb9a0f5, 0x62d1a6, 0xf092c5, 0x86acff, 0xb6ca6a,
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

/// 一条线段画成的折线（绝对像素坐标）。移植自 `src/engine/pathData.ts`。
///
/// 跨车道用**斜线**过渡：线在自己的车道里笔直地走，只在靠近另一端时用一段占一行高的斜线切过去。
/// 跨越整段高度的曲线一旦跨十几行就横扫几百像素，看不出连的是哪两个提交（TS 版换过两版才定下）。
/// 斜线正好占一行高，所有分叉 / 合并的斜率才一致。
pub fn segment_points(s: &PathSegment, row_height: f32) -> Vec<(f32, f32)> {
    if !s.curve {
        return vec![(s.x1, s.y1), (s.x2, s.y2)];
    }
    // 父子相邻时整段距离就等于一行，斜线占满全程，中间不该再插一个转折点（会画出零长度竖线）
    let span = (s.y2 - s.y1).abs();
    let diag = row_height.min(span);
    let mut pts = vec![(s.x1, s.y1)];
    if s.corner_at_top {
        // 第二父：从子节点立刻斜进父提交的车道，再一路竖下去
        let turn = s.y1 + diag;
        pts.push((s.x2, turn));
        if turn != s.y2 {
            pts.push((s.x2, s.y2));
        }
    } else {
        // 第一父：在子节点的车道里竖下来，最后一行才斜过去
        let turn = s.y2 - diag;
        if turn != s.y1 {
            pts.push((s.x1, turn));
        }
        pts.push((s.x2, s.y2));
    }
    pts
}

/// 虚线的实段与空段长度，与 Tauri 版 `strokeDasharray="3 3"` 相同。
pub const DASH: f32 = 3.0;

/// 视口（绝对像素坐标）。左边界恒为 0，不用传。
#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub top: f32,
    pub bottom: f32,
    pub right: f32,
}

/// 线段落在视口里的那一截折线；看不见时为空。
///
/// 描边和切虚线的开销跟着折线长度走，而一条线可能跨几千行（HEAD 在很下面时，工作区伪行的虚线
/// 有十几万像素长）。整条交给绘制层，每一帧都要为屏幕外的部分付钱，所以先裁再画。
///
/// 起点会比视口上缘再靠上一点，退到整数个虚线周期处：虚线从折线起点开始数，
/// 起点随滚动任意移动的话，虚线看上去会沿着线爬。
pub fn visible_points(s: &PathSegment, row_height: f32, view: Viewport) -> Vec<(f32, f32)> {
    if s.x1.min(s.x2) > view.right || s.y1.max(s.y2) < view.top || s.y1.min(s.y2) > view.bottom {
        return Vec::new();
    }
    let pts = segment_points(s, row_height);
    // 布局保证父在子下方，折线一路向下；不满足时不裁，照原样画
    if s.y2 <= s.y1 {
        return pts;
    }
    let length = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);

    // 折线起点到视口上缘的弧长
    let mut enter = 0.0;
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b.1 < view.top {
            enter += length(a, b);
            continue;
        }
        if a.1 < view.top {
            enter += length(a, b) * (view.top - a.1) / (b.1 - a.1);
        }
        break;
    }
    let from = enter - enter % (2.0 * DASH);

    let mut out = Vec::new();
    let mut travelled = 0.0;
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let start = travelled;
        let len = length(a, b);
        travelled += len;
        if travelled <= from {
            continue;
        }
        if a.1 > view.bottom {
            break;
        }
        let lerp = |t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        if out.is_empty() {
            out.push(lerp((from - start).max(0.0) / len));
        }
        if b.1 > view.bottom {
            out.push(lerp((view.bottom - a.1) / (b.1 - a.1)));
            break;
        }
        out.push(b);
    }
    // 第二父的线在上端就拐走：起点在左侧车道，视口里的那一截却可能全在右边界之外
    if out.iter().all(|p| p.0 > view.right) {
        out.clear();
    }
    out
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
        assert_eq!(lane_color(1), 0xf79083);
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

    // ---- toPathData（TS 断言 SVG 字符串里的点，这里直接断言点）----

    const ROW: f32 = 24.0;

    fn curve(x1: f32, y1: f32, x2: f32, y2: f32, corner_at_top: bool) -> PathSegment {
        PathSegment {
            curve: true,
            corner_at_top,
            ..seg(x1, y1, x2, y2)
        }
    }

    #[test]
    fn same_lane_is_one_straight_line() {
        assert_eq!(
            segment_points(&seg(10.0, 12.0, 10.0, 60.0), ROW),
            [(10.0, 12.0), (10.0, 60.0)]
        );
    }

    #[test]
    fn cross_lane_uses_only_straight_pieces() {
        // TS 断言不出现圆弧指令；折线天然只有直线，这里断言每段要么竖直要么正好一行高的斜线
        let pts = segment_points(&curve(10.0, 12.0, 34.0, 108.0, false), ROW);
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            assert!(a.0 == b.0 || (b.1 - a.1).abs() <= ROW, "{a:?} → {b:?}");
        }
    }

    #[test]
    fn first_parent_runs_down_then_diagonal_in_last_row() {
        let pts = segment_points(&curve(10.0, 12.0, 34.0, 108.0, false), ROW);
        assert_eq!(pts, [(10.0, 12.0), (10.0, 108.0 - ROW), (34.0, 108.0)]);
    }

    #[test]
    fn second_parent_diagonal_first_then_runs_down() {
        let pts = segment_points(&curve(10.0, 12.0, 34.0, 108.0, true), ROW);
        assert_eq!(pts, [(10.0, 12.0), (34.0, 12.0 + ROW), (34.0, 108.0)]);
    }

    #[test]
    fn crossing_leftwards_is_also_a_diagonal() {
        let pts = segment_points(&curve(34.0, 12.0, 10.0, 108.0, false), ROW);
        assert_eq!(pts[1], (34.0, 108.0 - ROW));
        assert_eq!(pts[2], (10.0, 108.0));
    }

    #[test]
    fn adjacent_parent_is_a_single_diagonal() {
        let pts = segment_points(&curve(10.0, 12.0, 34.0, 36.0, false), ROW);
        assert_eq!(pts, [(10.0, 12.0), (34.0, 36.0)]);
    }

    #[test]
    fn adjacent_second_parent_also_has_two_points() {
        let pts = segment_points(&curve(10.0, 12.0, 34.0, 36.0, true), ROW);
        assert_eq!(pts, [(10.0, 12.0), (34.0, 36.0)]);
    }

    #[test]
    fn diagonal_never_exceeds_the_span() {
        // 父子距离小于一行高时斜线收敛到实际距离，不画反向折返
        let pts = segment_points(&curve(10.0, 12.0, 34.0, 24.0, false), ROW);
        assert!(pts.iter().all(|&(_, y)| (12.0..=24.0).contains(&y)));
    }

    #[test]
    fn segments_are_independent_polylines() {
        // TS 断言两段拼成的 path 里有两个 M；这里每段各出一条折线，起点各是自己的 (x1, y1)
        let a = segment_points(&seg(10.0, 12.0, 10.0, 36.0), ROW);
        let b = segment_points(&curve(10.0, 36.0, 34.0, 84.0, false), ROW);
        assert_eq!(a[0], (10.0, 12.0));
        assert_eq!(b[0], (10.0, 36.0));
    }

    // ---- visible_points：只留视口内的部分 ----

    const VIEW: Viewport = Viewport {
        top: 1000.0,
        bottom: 1900.0,
        right: 480.0,
    };

    #[test]
    fn segment_inside_viewport_is_untouched() {
        let s = curve(10.0, 1100.0, 34.0, 1300.0, false);
        assert_eq!(visible_points(&s, ROW, VIEW), segment_points(&s, ROW));
    }

    #[test]
    fn long_line_is_cut_to_viewport_on_a_dash_boundary() {
        // HEAD 在很下面：工作区伪行的虚线长约 14 万像素，切虚线的开销必须只跟视口有关
        let s = PathSegment {
            dashed: true,
            ..seg(10.0, 14.0, 10.0, 140_014.0)
        };
        let pts = visible_points(&s, ROW, VIEW);
        assert_eq!(pts.len(), 2);
        let (start, end) = (pts[0].1, pts[1].1);
        assert!(
            start <= VIEW.top && start > VIEW.top - 2.0 * DASH,
            "{start}"
        );
        // 起点离线段真正的起点是整数个虚线周期，滚动时虚线才不会爬动
        assert_eq!((start - 14.0) % (2.0 * DASH), 0.0);
        assert_eq!(end, VIEW.bottom);
    }

    #[test]
    fn cut_inside_the_diagonal_keeps_dash_phase() {
        // 视口上缘落在最后一行的斜线里：退回整周期后起点仍在折线上，弧长是周期的整数倍
        let s = curve(10.0, 12.0, 34.0, 1010.0, false);
        let turn = 1010.0 - ROW;
        let pts = visible_points(&s, ROW, VIEW);
        assert_eq!(pts.last(), Some(&(34.0, 1010.0)));
        let (x, y) = pts[0];
        assert!((x - 10.0 - (y - turn)).abs() < 0.01, "不在斜线上：{x},{y}");
        let arc = (turn - 12.0) + (x - 10.0).hypot(y - turn);
        let phase = arc % (2.0 * DASH);
        assert!(phase.min(2.0 * DASH - phase) < 0.01, "{phase}");
    }

    #[test]
    fn segments_above_below_or_right_of_viewport_are_dropped() {
        for s in [
            seg(10.0, 0.0, 10.0, 900.0),
            seg(10.0, 2000.0, 10.0, 3000.0),
            seg(490.0, 0.0, 490.0, 3000.0),
        ] {
            assert_eq!(visible_points(&s, ROW, VIEW), [], "{s:?}");
        }
    }

    #[test]
    fn segment_whose_visible_part_is_right_of_viewport_is_dropped() {
        // 子节点在左侧车道，但在视口上方就已经拐进很靠右的车道
        let s = curve(10.0, 100.0, 5000.0, 3000.0, true);
        assert_eq!(visible_points(&s, ROW, VIEW), []);
    }

    #[test]
    fn segment_reaching_in_from_the_right_is_kept() {
        let s = curve(5000.0, 0.0, 10.0, 1500.0, false);
        assert_eq!(visible_points(&s, ROW, VIEW).last(), Some(&(10.0, 1500.0)));
    }
}
