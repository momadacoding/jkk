//! iced 原型：布局与 GPUI 原型一致——左边 commit graph，右上提交信息输入框，右下 HEAD 的 diff。
//!
//! iced 0.14 没有虚拟列表，这里手写：`scrollable` 里放「上占位 + 可见行 + 下占位」，
//! `on_scroll` 记下偏移，`responsive` 拿到窗格真实高度，`view` 只构建可见行（上下各多 OVERSCAN 行）。
//! OVERSCAN 取 1，让每帧构建的行数与 GPUI 的 uniform_list（只建可见区）基本一致，CPU/帧才可比。
//! diff 没有现成控件，用 iced_highlighter（syntect）预先算好每行的高亮，再按同样方式虚拟化。
//!
//! `--bench graph|diff`：订阅 `window::frames()`，预热后每帧对对应窗格发 `scroll_by`，统计帧间隔后退出。

use std::ops::Range;
use std::time::Instant;

use common::{BenchArgs, BenchKind, CommitRow, DiffLine, DiffLineKind, FrameStats, GraphRow, Half};
use iced::highlighter::{self, Stream};
use iced::widget::canvas::{self, Frame, Path, Stroke};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::{
    Id, canvas as canvas_widget, column, container, keyed, keyed_column, responsive, rich_text,
    row, scrollable, space, span, text, text_editor, text_input,
};
use iced::{
    Color, Element, Fill, Font, Point, Rectangle, Renderer, Subscription, Task, Theme, mouse,
    window,
};

const ROW_H: f32 = 24.0;
const DIFF_ROW_H: f32 = 20.0;
const LANE_W: f32 = 14.0;
/// 可见区上下各多构建几行
const OVERSCAN: usize = 1;
const MIN_WARMUP_FRAMES: usize = 10;

const LANE_COLORS: [u32; 8] = [
    0x1f77b4, 0xff7f0e, 0x2ca02c, 0xd62728, 0x9467bd, 0x8c564b, 0xe377c2, 0x17becf,
];
const MUTED: Color = Color::from_rgb8(0x6b, 0x72, 0x80);

fn hex(c: u32) -> Color {
    Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn lane_color(i: u16) -> Color {
    hex(LANE_COLORS[i as usize % LANE_COLORS.len()])
}

fn lane_x(i: u16) -> f32 {
    LANE_W / 2.0 + 4.0 + i as f32 * LANE_W
}

/// 一行 diff 的高亮片段：字节范围 + 颜色
type Spans = Vec<(Range<usize>, Option<Color>)>;

struct Spike {
    commits: Vec<CommitRow>,
    graph: Vec<GraphRow>,
    diff: Vec<DiffLine>,
    diff_spans: Vec<Spans>,
    graph_offset: f32,
    diff_offset: f32,
    summary: String,
    body: text_editor::Content,
    args: BenchArgs,
    stats: FrameStats,
    frame_no: usize,
    done: bool,
    load_ms: f64,
}

#[derive(Debug, Clone)]
enum Message {
    GraphScrolled(f32),
    DiffScrolled(f32),
    Frame(Instant),
    Summary(String),
    Body(text_editor::Action),
}

fn graph_id() -> Id {
    Id::new("graph")
}
fn diff_id() -> Id {
    Id::new("diff")
}

/// 可见行区间（含 overscan）
fn visible(offset: f32, view_h: f32, row_h: f32, total: usize) -> Range<usize> {
    let first = ((offset / row_h).floor() as usize).saturating_sub(OVERSCAN);
    let count = (view_h / row_h).ceil() as usize + OVERSCAN * 2;
    first.min(total)..(first + count).min(total)
}

impl Spike {
    fn boot(args: BenchArgs, started: Instant) -> Self {
        let commits = common::load_commits(&args.repo, args.limit).expect("读取提交失败");
        let graph = common::layout(&commits);
        let patch = common::head_patch(&args.repo).expect("读取 HEAD diff 失败");
        let diff = common::parse_patch(&patch);
        let diff_spans = highlight(&diff);
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "加载 {} 个提交 + 布局 + diff + 高亮：{load_ms:.0} ms",
            commits.len()
        );
        Self {
            commits,
            graph,
            diff,
            diff_spans,
            graph_offset: 0.0,
            diff_offset: 0.0,
            summary: String::new(),
            body: text_editor::Content::new(),
            args,
            stats: FrameStats::new(started),
            frame_no: 0,
            done: false,
            load_ms,
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::GraphScrolled(y) => self.graph_offset = y,
            Message::DiffScrolled(y) => self.diff_offset = y,
            Message::Summary(s) => self.summary = s,
            Message::Body(action) => self.body.perform(action),
            Message::Frame(at) => return self.on_frame(at),
        }
        Task::none()
    }

    /// `now` 是 window::frames() 给的本帧时间点（RedrawRequested 时刻），对应 GPUI 侧 render 开始的时刻
    fn on_frame(&mut self, now: Instant) -> Task<Message> {
        self.frame_no += 1;
        if self.frame_no == 1 {
            self.stats.first(now);
        }
        let Some(kind) = self.args.bench.filter(|_| !self.done) else {
            return Task::none();
        };
        if self.frame_no.is_multiple_of(60) {
            eprintln!(
                "帧 {} @ {:.1}s，已计 {}",
                self.frame_no,
                self.stats.elapsed_s(now),
                self.stats.frames()
            );
        }
        let warmed =
            self.frame_no > MIN_WARMUP_FRAMES && self.stats.warmed_up(now, self.args.warmup_s);
        if !warmed {
            return Task::none();
        }
        self.stats.frame(now);
        if self.stats.frames() >= self.args.frames {
            self.done = true;
            let name = match kind {
                BenchKind::Graph => "graph",
                BenchKind::Diff => "diff",
            };
            let diff_top = (self.diff_offset / DIFF_ROW_H) as usize;
            let diff_top_line = self
                .diff
                .get(diff_top)
                .and_then(|l| l.new_no.or(l.old_no))
                .unwrap_or(0);
            self.stats.report(
                &self.args,
                "iced",
                name,
                &[
                    ("commits", self.commits.len().to_string()),
                    ("load_ms", format!("{:.1}", self.load_ms)),
                    ("graph_offset_px", format!("{:.0}", self.graph_offset)),
                    ("diff_top_line", diff_top_line.to_string()),
                ],
            );
            return iced::exit();
        }
        let id = match kind {
            BenchKind::Graph => graph_id(),
            BenchKind::Diff => diff_id(),
        };
        operation::scroll_by(
            id,
            AbsoluteOffset {
                x: 0.0,
                y: self.args.speed,
            },
        )
    }

    fn view(&self) -> Element<'_, Message> {
        row![
            container(responsive(|size| self.graph_view(size.height)))
                .width(iced::Length::FillPortion(3))
                .height(Fill),
            column![
                container(
                    column![
                        text("提交信息（T2：用微软拼音输入中文）").size(14),
                        text_input("提交摘要", &self.summary).on_input(Message::Summary),
                        text_editor(&self.body)
                            .placeholder("详细说明")
                            .on_action(Message::Body)
                            .height(150),
                    ]
                    .spacing(8)
                )
                .padding(12),
                responsive(|size| self.diff_view(size.height)),
            ]
            .width(iced::Length::FillPortion(2))
            .height(Fill),
        ]
        .into()
    }

    fn graph_view(&self, view_h: f32) -> Element<'_, Message> {
        let total = self.commits.len();
        let range = visible(self.graph_offset, view_h, ROW_H, total);
        let top = range.start as f32 * ROW_H;
        let bottom = (total - range.end) as f32 * ROW_H;
        let rows = range.map(|ix| (ix, self.graph_row(ix)));
        scrollable(virtual_column(top, rows, bottom))
            .id(graph_id())
            .on_scroll(|vp| Message::GraphScrolled(vp.absolute_offset().y))
            .height(Fill)
            .into()
    }

    fn graph_row(&self, ix: usize) -> Element<'_, Message> {
        let c = &self.commits[ix];
        let g = &self.graph[ix];
        let width = g.width.max(1) as f32 * LANE_W + 8.0;
        let mut r = row![canvas_widget(GraphCell(g)).width(width).height(ROW_H)]
            .spacing(8)
            .padding([0, 8])
            .height(ROW_H)
            .align_y(iced::Alignment::Center);
        for name in c.refs.iter().take(2) {
            r = r.push(
                container(text(name.as_str()).size(13).color(hex(0x1e3a8a)))
                    .padding([0, 4])
                    .style(|_| container::Style {
                        background: Some(hex(0xdbeafe).into()),
                        ..Default::default()
                    }),
            );
        }
        r.push(
            container(
                text(c.summary.as_str())
                    .size(14)
                    .wrapping(text::Wrapping::None),
            )
            .width(Fill)
            .clip(true),
        )
        .push(text(c.author.as_str()).size(14).color(MUTED).width(70))
        .push(text(c.date.as_str()).size(14).color(MUTED).width(130))
        .push(
            text(c.short.as_str())
                .size(14)
                .color(MUTED)
                .font(Font::MONOSPACE)
                .width(80),
        )
        .into()
    }

    fn diff_view(&self, view_h: f32) -> Element<'_, Message> {
        let total = self.diff.len();
        let range = visible(self.diff_offset, view_h, DIFF_ROW_H, total);
        let top = range.start as f32 * DIFF_ROW_H;
        let bottom = (total - range.end) as f32 * DIFF_ROW_H;
        let rows = range.map(|ix| (ix, self.diff_row(ix)));
        scrollable(virtual_column(top, rows, bottom))
            .id(diff_id())
            .on_scroll(|vp| Message::DiffScrolled(vp.absolute_offset().y))
            .height(Fill)
            .into()
    }

    fn diff_row(&self, ix: usize) -> Element<'_, Message> {
        let l = &self.diff[ix];
        let (bg, sign) = match l.kind {
            DiffLineKind::Added => (Some(hex(0xe6ffec)), "+"),
            DiffLineKind::Removed => (Some(hex(0xffebe9)), "-"),
            DiffLineKind::Hunk => (Some(hex(0xddf4ff)), ""),
            DiffLineKind::FileHeader => (Some(hex(0xf6f8fa)), ""),
            DiffLineKind::Context => (None, ""),
        };
        let num = |n: Option<u32>| {
            text(n.map(|n| n.to_string()).unwrap_or_default())
                .size(13)
                .color(MUTED)
                .width(48)
        };
        let spans = self.diff_spans[ix]
            .iter()
            .map(|(r, c)| span::<(), Font>(&l.text[r.clone()]).color_maybe(*c))
            .collect::<Vec<_>>();
        container(
            row![
                num(l.old_no),
                num(l.new_no),
                text(sign).size(13).width(14),
                // 诊断开关：SPIKE_DIFF_PLAIN=1 换成单色 text，SPIKE_DIFF_FONT=<名字> 换 diff 字体，
                // 用来区分「多 span 富文本」和「CJK 回退字体」各占多少开销
                match diag_plain() {
                    true => Element::from(
                        text(l.text.as_str())
                            .size(13)
                            .font(diag_font())
                            .wrapping(text::Wrapping::None)
                    ),
                    false => rich_text(spans)
                        .size(13)
                        .font(diag_font())
                        .wrapping(text::Wrapping::None)
                        .into(),
                },
            ]
            .spacing(4)
            .align_y(iced::Alignment::Center),
        )
        .height(DIFF_ROW_H)
        .width(Fill)
        .clip(true)
        .style(move |_| container::Style {
            background: bg.map(Into::into),
            ..Default::default()
        })
        .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        if self.args.bench.is_some() && !self.done {
            window::frames().map(Message::Frame)
        } else {
            Subscription::none()
        }
    }
}

fn diag_plain() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("SPIKE_DIFF_PLAIN").is_ok_and(|v| v == "1"))
}

fn diag_font() -> Font {
    static V: std::sync::OnceLock<Font> = std::sync::OnceLock::new();
    *V.get_or_init(|| match std::env::var("SPIKE_DIFF_FONT") {
        Ok(name) => Font::with_name(Box::leak(name.into_boxed_str())),
        // 默认用新宋体（NSimSun）：Windows 自带、等宽、含中文。
        // 用 Font::MONOSPACE 时中文要走回退字体，实测 4K 下 diff 滚动每帧 CPU 约 50 ms、只有 20 fps；
        // 换成自带中文的字体后约 3.6 ms。见 decisions 日志 Task 4。
        Err(_) => Font::with_name("NSimSun"),
    })
}

/// 虚拟列表的内容列：上占位 + 可见行 + 下占位。
///
/// 用 keyed_column、以行号作 key，让每行的控件状态（排版缓存）跟着行走，而不是跟着位置走。
/// 注意：diff 滚动慢的真正原因是中文回退字体（见 diag_font），换 keyed 本身没有测出差别，
/// 这里保留它只是因为这是 iced 虚拟列表的惯用写法。占位行用 usize::MAX 附近的 key，不会和行号冲突。
fn virtual_column<'a>(
    top: f32,
    rows: impl Iterator<Item = (usize, Element<'a, Message>)>,
    bottom: f32,
) -> keyed::Column<'a, usize, Message> {
    keyed_column(
        std::iter::once((usize::MAX - 1, space().height(top).into()))
            .chain(rows)
            .chain(std::iter::once((usize::MAX, space().height(bottom).into()))),
    )
    .width(Fill)
}

/// 预先给 diff 每一行算高亮（syntect）。代码行按顺序喂给同一个流，头部行不着色。
fn highlight(lines: &[DiffLine]) -> Vec<Spans> {
    let mut stream = Stream::new(&highlighter::Settings {
        theme: highlighter::Theme::InspiredGitHub,
        token: "rs".to_string(),
    });
    lines
        .iter()
        .map(|l| match l.kind {
            DiffLineKind::Context | DiffLineKind::Added | DiffLineKind::Removed => {
                let spans: Spans = stream
                    .highlight_line(&l.text)
                    .map(|(r, h)| (r, h.color()))
                    .collect();
                stream.commit();
                spans
            }
            _ => vec![(0..l.text.len(), None)],
        })
        .collect()
}

/// 一行提交图：本行内的线段 + 节点圆点
struct GraphCell<'a>(&'a GraphRow);

impl<Message> canvas::Program<Message> for GraphCell<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let mid = ROW_H / 2.0;
        for seg in &self.0.segments {
            let (y1, y2) = match seg.half {
                Half::Top => (0.0, mid),
                Half::Bottom => (mid, ROW_H),
            };
            let path = Path::line(
                Point::new(lane_x(seg.from), y1),
                Point::new(lane_x(seg.to), y2),
            );
            frame.stroke(
                &path,
                Stroke::default()
                    .with_color(lane_color(seg.color))
                    .with_width(1.5),
            );
        }
        frame.fill(
            &Path::circle(Point::new(lane_x(self.0.node), mid), 4.0),
            lane_color(self.0.node),
        );
        vec![frame.into_geometry()]
    }
}

fn main() -> iced::Result {
    let started = Instant::now();
    let args = BenchArgs::from_env();
    iced::application(
        move || Spike::boot(args.clone(), started),
        Spike::update,
        Spike::view,
    )
    .title("iced 原型")
    .subscription(Spike::subscription)
    .theme(|_: &Spike| Theme::Light)
    .default_font(Font::with_name("Microsoft YaHei UI"))
    .window(window::Settings {
        maximized: true,
        ..Default::default()
    })
    .run()
}
