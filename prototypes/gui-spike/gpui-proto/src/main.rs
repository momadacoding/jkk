//! GPUI 原型：左边 5 万提交的 commit graph（uniform_list 虚拟列表 + canvas 画线），
//! 右上提交信息输入框（测中文输入法），右下 HEAD 的 diff（gpui-component 的 Diff 控件）。
//!
//! `--bench graph|diff`：预热后每帧往对应窗格发一个合成滚轮事件，统计帧间隔后退出。

use std::rc::Rc;
use std::time::Instant;

use common::{BenchArgs, BenchKind, CommitRow, FrameStats, GraphRow, Half};
use gpui_kit::component::diff::{Diff, DiffFile, DiffState};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::*;

const ROW_H: f32 = 24.0;
const LANE_W: f32 = 14.0;
/// 预热至少这么多帧，再加上 `--warmup` 秒（见 BenchArgs::warmup_s）
const MIN_WARMUP_FRAMES: usize = 10;

const LANE_COLORS: [u32; 8] = [
    0x1f77b4, 0xff7f0e, 0x2ca02c, 0xd62728, 0x9467bd, 0x8c564b, 0xe377c2, 0x17becf,
];

fn lane_color(i: u16) -> Hsla {
    rgb(LANE_COLORS[i as usize % LANE_COLORS.len()]).into()
}

fn lane_x(i: u16) -> f32 {
    LANE_W / 2.0 + 4.0 + i as f32 * LANE_W
}

struct Spike {
    commits: Rc<Vec<CommitRow>>,
    graph: Rc<Vec<GraphRow>>,
    graph_scroll: UniformListScrollHandle,
    diff: Entity<DiffState>,
    summary: Entity<InputState>,
    body: Entity<TextareaState>,
    args: BenchArgs,
    stats: FrameStats,
    frame_no: usize,
    done: bool,
    load_ms: f64,
}

impl Spike {
    fn graph_row(&self, ix: usize) -> impl IntoElement + use<> {
        let c = &self.commits[ix];
        let graph = self.graph.clone();
        let width = graph[ix].width.max(1) as f32 * LANE_W + 8.0;
        div()
            .id(ix)
            .h(px(ROW_H))
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .text_sm()
            .hover(|s| s.bg(rgb(0xeef3fb)))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| paint_graph_row(&graph[ix], bounds, window),
                )
                .w(px(width))
                .h_full()
                .flex_none(),
            )
            .children(c.refs.iter().take(2).map(|r| {
                div()
                    .flex_none()
                    .px_1()
                    .rounded_sm()
                    .bg(rgb(0xdbeafe))
                    .text_color(rgb(0x1e3a8a))
                    .child(SharedString::from(r.clone()))
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(c.summary.clone())),
            )
            .child(
                div()
                    .w(px(70.))
                    .flex_none()
                    .text_color(rgb(0x6b7280))
                    .child(SharedString::from(c.author.clone())),
            )
            .child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .text_color(rgb(0x6b7280))
                    .child(SharedString::from(c.date.clone())),
            )
            .child(
                div()
                    .w(px(80.))
                    .flex_none()
                    .font_family("Consolas")
                    .text_color(rgb(0x6b7280))
                    .child(SharedString::from(c.short.clone())),
            )
    }

    /// 往窗格中心发一个合成滚轮事件，走的是和真实滚轮一样的分发路径
    fn drive_scroll(kind: BenchKind, speed: f32, window: &mut Window, cx: &mut App) {
        let vp = window.viewport_size();
        let position = match kind {
            BenchKind::Graph => point(vp.width * 0.3, vp.height * 0.5),
            BenchKind::Diff => point(vp.width * 0.8, vp.height * 0.7),
        };
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.), px(-speed))),
                ..Default::default()
            }),
            cx,
        );
    }
}

fn paint_graph_row(row: &GraphRow, bounds: Bounds<Pixels>, window: &mut Window) {
    let top = bounds.origin.y;
    let mid = top + px(ROW_H / 2.0);
    let bottom = top + px(ROW_H);
    let x0 = bounds.origin.x;
    for seg in &row.segments {
        let (y1, y2) = match seg.half {
            Half::Top => (top, mid),
            Half::Bottom => (mid, bottom),
        };
        let mut b = PathBuilder::stroke(px(1.5));
        b.move_to(point(x0 + px(lane_x(seg.from)), y1));
        b.line_to(point(x0 + px(lane_x(seg.to)), y2));
        if let Ok(path) = b.build() {
            window.paint_path(path, lane_color(seg.color));
        }
    }
    let r = 4.0;
    let center = point(x0 + px(lane_x(row.node)), mid);
    window.paint_quad(quad(
        Bounds::new(
            point(center.x - px(r), center.y - px(r)),
            size(px(r * 2.), px(r * 2.)),
        ),
        px(r),
        lane_color(row.node),
        px(0.),
        transparent_black(),
        Default::default(),
    ));
}

impl Render for Spike {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t0 = Instant::now();
        self.frame_no += 1;
        if self.frame_no == 1 {
            self.stats.first(t0);
        }
        let warmed =
            self.frame_no > MIN_WARMUP_FRAMES && self.stats.warmed_up(t0, self.args.warmup_s);
        let measuring = self.args.bench.is_some() && warmed && !self.done;
        if self.args.bench.is_some() && self.frame_no.is_multiple_of(60) {
            eprintln!(
                "帧 {} @ {:.1}s，已计 {}",
                self.frame_no,
                self.stats.elapsed_s(t0),
                self.stats.frames()
            );
        }
        if measuring {
            self.stats.frame(t0);
        }

        let count = self.commits.len();
        let tree = div()
            .size_full()
            .flex()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x111827))
            .font_family("Microsoft YaHei UI")
            .child(
                div()
                    .w(relative(0.6))
                    .h_full()
                    .border_r_1()
                    .border_color(rgb(0xe5e7eb))
                    .child(
                        uniform_list(
                            "graph",
                            count,
                            cx.processor(|this, range: std::ops::Range<usize>, _window, _cx| {
                                range.map(|ix| this.graph_row(ix)).collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.graph_scroll)
                        .size_full(),
                    ),
            )
            .child(
                div()
                    .w(relative(0.4))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .border_b_1()
                            .border_color(rgb(0xe5e7eb))
                            .child(div().text_sm().child("提交信息（T2：用微软拼音输入中文）"))
                            .child(Input::new(&self.summary))
                            .child(Textarea::new(&self.body)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Diff::new(&self.diff).size_full()),
                    ),
            );

        if let Some(kind) = self.args.bench.filter(|_| !self.done) {
            if self.stats.frames() >= self.args.frames {
                self.done = true;
                let kind_name = match kind {
                    BenchKind::Graph => "graph",
                    BenchKind::Diff => "diff",
                };
                // 证明真的滚动了：列表偏移、diff 顶部可见行
                let graph_offset = f32::from(self.graph_scroll.0.borrow().base_handle.offset().y);
                let diff_top = self
                    .diff
                    .read(cx)
                    .top_visible_line(gpui_kit::component::diff::DiffSide::Modified)
                    .map(|p| format!("{p:?}"))
                    .unwrap_or_default();
                self.stats.report(
                    &self.args,
                    "gpui",
                    kind_name,
                    &[
                        ("commits", count.to_string()),
                        ("load_ms", format!("{:.1}", self.load_ms)),
                        ("graph_offset_px", format!("{graph_offset:.0}")),
                        ("diff_top_line", format!("{diff_top:?}")),
                    ],
                );
                cx.quit();
            } else {
                let speed = self.args.speed;
                if warmed {
                    window.on_next_frame(move |window, cx| {
                        Spike::drive_scroll(kind, speed, window, cx)
                    });
                }
                window.request_animation_frame();
            }
        }
        tree
    }
}

fn main() {
    let started = Instant::now();
    let args = BenchArgs::from_env();
    let commits = common::load_commits(&args.repo, args.limit).expect("读取提交失败");
    let graph = common::layout(&commits);
    let patch = common::head_patch(&args.repo).expect("读取 HEAD diff 失败");
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "加载 {} 个提交 + 布局 + diff：{load_ms:.0} ms",
        commits.len()
    );

    application().with_assets(assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1600.), px(1000.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Maximized(bounds)),
            ..Default::default()
        };
        open_window(options, cx, move |window, cx| {
            let files = DiffFile::parse(&patch).expect("解析 patch 失败");
            let diff = cx.new(|cx| DiffState::new(files, cx));
            let summary = cx.new(|cx| InputState::new(window, cx).placeholder("提交摘要"));
            let body = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(6)
                    .placeholder("详细说明")
            });
            cx.new(|_| Spike {
                commits: Rc::new(commits),
                graph: Rc::new(graph),
                graph_scroll: UniformListScrollHandle::new(),
                diff,
                summary,
                body,
                stats: FrameStats::new(started),
                args,
                frame_no: 0,
                done: false,
                load_ms,
            })
        })
        .detach_and_log_err(cx);
    });
}
