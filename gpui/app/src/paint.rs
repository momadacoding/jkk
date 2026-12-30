//! 提交图的线与圆点，画在列表上方的一层 canvas 里。对应 Tauri 版 `src/engine/svgRenderer.tsx`。
//!
//! 坐标来自 jkk-view（整条历史的绝对像素）；这里按滚动偏移平移到屏幕上，只画可见条带。

use gpui_kit::*;
use jkk_view::graph::model::{GraphModel, NodeShape, LANE_WIDTH, ROW_HEIGHT};
use jkk_view::graph::paths::{lane_color, visible_points, Viewport, DASH};
use jkk_view::graph::standing::Standing;

use crate::svn_state::Known;
use crate::theme;

/// 线宽，与 SVG 的 `strokeWidth={2}` 相同。
const LINE_WIDTH: f32 = 2.0;

fn color(c: u32) -> Hsla {
    rgb(c).into()
}

/// 坐标是 f32 的绝对像素：50 万行（约 1400 万像素）时精度才降到 1px；`graph::load` 最多读 5000 个提交。
///
/// 画可见条带内的线与圆点。`bounds` 是 canvas（图那一列的视口），`scroll_top` 是列表滚过的像素。
pub fn paint_graph(
    model: &GraphModel,
    bounds: Bounds<Pixels>,
    scroll_top: f32,
    known: Option<&Known>,
    window: &mut Window,
) {
    let origin = bounds.origin;
    let to_screen = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y - scroll_top));
    let height = f32::from(bounds.size.height);
    // 条带上下各多一行：圆点与拐角跨在可见边缘上时也要画出来，由 content mask 裁掉
    let width = f32::from(bounds.size.width);
    let view = Viewport {
        top: scroll_top - ROW_HEIGHT,
        bottom: scroll_top + height + ROW_HEIGHT,
        right: width + LINE_WIDTH / 2.0,
    };

    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for path in &model.paths {
            let line_color = color(path.color);
            for s in &path.segments {
                let pts = visible_points(s, ROW_HEIGHT, view);
                let Some((&(x, y), rest)) = pts.split_first() else {
                    continue;
                };
                let mut b = PathBuilder::stroke(px(LINE_WIDTH));
                if s.dashed {
                    b = b.dash_array(&[px(DASH), px(DASH)]);
                }
                b.move_to(to_screen(x, y));
                for &(x, y) in rest {
                    b.line_to(to_screen(x, y));
                }
                if let Ok(p) = b.build() {
                    window.paint_path(p, line_color);
                }
            }
        }

        for row in model.visible_rows(scroll_top, height) {
            let Some(node) = model.rows.get(row) else {
                continue;
            };
            // 圆点不超出自己那条车道，车道整条在右边界外就不用画
            let lane_left = node.lane as f32 * LANE_WIDTH;
            if lane_left > width {
                continue;
            }
            let cx = lane_left + LANE_WIDTH / 2.0;
            let cy = row as f32 * ROW_HEIGHT + ROW_HEIGHT / 2.0;
            paint_node(
                model.node_shape(row),
                standing(model, row, known) != Standing::Here,
                to_screen(cx, cy),
                color(lane_color(node.lane)),
                window,
            );
        }
    });
}

/// SVG 的描边压在圆周上、内外各占一半；quad 的边框画在边界以内。
/// 所以 quad 的半径取「圆半径 + 半个线宽」，外轮廓才和 SVG 一样大。
fn ring(center: Point<Pixels>, r: f32, stroke: f32, fill: Hsla, border: Hsla, window: &mut Window) {
    let outer = r + stroke / 2.0;
    window.paint_quad(quad(
        Bounds::new(
            point(center.x - px(outer), center.y - px(outer)),
            size(px(outer * 2.), px(outer * 2.)),
        ),
        px(outer),
        fill,
        px(stroke),
        border,
        Default::default(),
    ));
}

/// 这一行的 revision 当前分支有没有。
pub fn standing(model: &GraphModel, row: usize, known: Option<&Known>) -> Standing {
    let status = known.map(|k| &k.status);
    model.standing(row, status, known.and_then(|k| k.disk))
}

/// `hollow`：SVN 节点，当前分支还没有它。
fn paint_node(shape: NodeShape, hollow: bool, c: Point<Pixels>, lane: Hsla, window: &mut Window) {
    // 描边用底色：点和线之间留一圈缝，不再是一圈白边
    let gap: Hsla = rgb(theme::BG).into();
    match shape {
        // 工作区伪行：空心虚线圆，和真实提交的实心圆明确区分
        NodeShape::Workdir => {
            let r = 5.0;
            let mut b = PathBuilder::stroke(px(1.5)).dash_array(&[px(2.), px(2.)]);
            let steps = 32;
            for i in 0..=steps {
                let a = i as f32 / steps as f32 * std::f32::consts::TAU;
                let p = point(c.x + px(r * a.cos()), c.y + px(r * a.sin()));
                if i == 0 {
                    b.move_to(p);
                } else {
                    b.line_to(p);
                }
            }
            if let Ok(p) = b.build() {
                window.paint_path(p, lane);
            }
        }
        // 合并提交：空心环，填充与背景同色才成其为「环」
        NodeShape::Merge { head } => {
            let r = if head { 6.5 } else { 6.0 };
            ring(c, r, 3.0, rgb(theme::BG).into(), lane, window);
        }
        NodeShape::Commit { head } => {
            if head {
                // 当前提交：点外面再套一圈同色的环，不靠颜色也认得出
                ring(c, 7.0, 2.0, gap, lane, window);
                ring(c, 4.0, 0.0, lane, lane, window);
            } else {
                ring(c, 5.0, 1.5, lane, gap, window);
            }
        }
        // SVN 节点：菱形，半对角线取圆半径的 1.3 倍，面积与圆点大致相当
        NodeShape::Svn { head } => {
            let (r, stroke) = match (head, hollow) {
                (true, _) => (6.5, 2.5),
                (_, true) => (4.5, 2.0),
                _ => (5.0, 1.5),
            };
            let d = px(r * 1.3);
            let corners = [
                point(c.x, c.y - d),
                point(c.x + d, c.y),
                point(c.x, c.y + d),
                point(c.x - d, c.y),
            ];
            let mut fill = PathBuilder::fill();
            fill.move_to(corners[0]);
            for &p in &corners[1..] {
                fill.line_to(p);
            }
            fill.close();
            if let Ok(p) = fill.build() {
                window.paint_path(p, if hollow { gap } else { lane });
            }
            let mut edge = PathBuilder::stroke(px(stroke));
            edge.move_to(corners[0]);
            for &p in &corners[1..] {
                edge.line_to(p);
            }
            edge.close();
            if let Ok(p) = edge.build() {
                // 当前提交的菱形描亮边，和别的版本区分开
                let edge_color = if head {
                    rgb(theme::FG).into()
                } else if hollow {
                    lane
                } else {
                    gap
                };
                window.paint_path(p, edge_color);
            }
        }
    }
}
