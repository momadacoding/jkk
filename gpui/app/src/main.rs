//! jkk 的 GPUI 前端（迁移阶段 1c：只读的提交图与提交详情）。
//!
//! 用法：`jkk-gpui [仓库路径]`。不给路径时弹出目录选择框；工具栏「打开…」随时换仓库。
//! 读图走 jkk-core 的 `graph::load`（libgit2，只读），布局走 jkk-view（与 Tauri 版同一套算法）。

// 不弹控制台窗口：与 Tauri 版一致（src-tauri/src/main.rs）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod detail;
mod fatal;
mod paint;
mod prefs_file;
mod prepare;
mod text;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use detail::DetailView;
use gpui_kit::component::resizable::{resizable_panel, v_resizable, ResizableState};
use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::{diff, graph};
use jkk_view::commit::detail::workdir_label;
use jkk_view::graph::lane_branch::format_lane_branch;
use jkk_view::graph::model::{GraphModel, LANE_WIDTH, ROW_HEIGHT};
use jkk_view::graph::paths::{lane_color, lane_tint};
use jkk_view::graph::ref_pills::{build_ref_pills, gone_upstream_tooltip};
use jkk_view::graph::workdir::{unborn_graph_hint, GraphState, WORKDIR_ID};

/// 配色与字体，取自 Tauri 版 `src/styles.css`（深色主题）。
mod theme {
    pub const BG: u32 = 0x1e1e1e;
    pub const FG: u32 = 0xd4d4d4;
    pub const TOOLBAR_BG: u32 = 0x252526;
    pub const BORDER: u32 = 0x333333;
    /// `--selected-bg: rgba(255, 255, 255, 0.1)`
    pub const HOVER_BG: u32 = 0xffffff1a;
    pub const META: u32 = 0x888888;
    pub const HASH: u32 = 0x9a9a9a;
    pub const WORKDIR: u32 = 0xffb74d;
    pub const ERROR: u32 = 0xf48771;
    pub const UI_FONT: &str = "Microsoft YaHei UI";
    pub const MONO_FONT: &str = "Cascadia Mono";
}

/// 图那一列最多画这么多条车道，再多的被裁掉（Tauri 版是横向滚动，1b 先不做）。
const MAX_VISIBLE_LANES: usize = 24;

enum Load {
    /// 还没选仓库
    Idle,
    Loading,
    Loaded(Rc<GraphModel>),
    Failed(String),
}

struct JkkWindow {
    repo: Option<PathBuf>,
    load: Load,
    scroll: UniformListScrollHandle,
    tz: TimeZone,
    /// 选中的提交
    selected: Option<String>,
    detail: Entity<DetailView>,
    /// 上下分栏的高度；换仓库时也保留
    split: Entity<ResizableState>,
    /// 工作区改动的文件数；没读回来或读失败时为 None
    change_count: Option<usize>,
    _status_task: Option<Task<()>>,
    /// 正在读的那一次；换仓库时旧任务随之丢弃
    _task: Option<Task<()>>,
}

impl JkkWindow {
    fn new(repo: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        // 读不到系统时区时退回 UTC，不让窗口起不来
        let tz = TimeZone::try_system().unwrap_or(TimeZone::UTC);
        let detail = cx.new(|cx| DetailView::new(tz.clone(), cx));
        let mut this = JkkWindow {
            repo: None,
            load: Load::Idle,
            scroll: UniformListScrollHandle::new(),
            tz,
            selected: None,
            detail,
            split: cx.new(|_| ResizableState::default()),
            change_count: None,
            _status_task: None,
            _task: None,
        };
        match repo {
            Some(path) => this.start_load(path, cx),
            None => this.prompt_open(cx),
        }
        this
    }

    fn prompt_open(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("打开仓库".into()),
        });
        cx.spawn(async move |this, cx| {
            // 取消、或平台对话框出错：什么都不做，留在当前仓库
            let Ok(Ok(Some(mut paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.pop() else { return };
            let _ = this.update(cx, |this, cx| this.start_load(path, cx));
        })
        .detach();
    }

    fn start_load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.repo = Some(path.clone());
        self.load = Load::Loading;
        self.scroll = UniformListScrollHandle::new();
        self.selected = None;
        self.change_count = None;
        self.detail.update(cx, |detail, cx| detail.clear(cx));
        self.load_status(&path, cx);
        let work = cx.background_executor().spawn(async move {
            let Some(p) = path.to_str() else {
                return Err("仓库路径不是有效的 UTF-8".to_string());
            };
            // 读图与布局都在后台线程：5000 个提交的布局也要几十毫秒，不卡界面
            graph::load(p).map(GraphModel::build).map_err(|e| e.message)
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(model) => Load::Loaded(Rc::new(model)),
                    Err(msg) => Load::Failed(msg),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 数工作区改动。与读图分开：大工作副本上要一秒多，图不该等它。
    fn load_status(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(path) = path.to_str().map(str::to_string) else {
            self._status_task = None;
            return;
        };
        let work = cx.background_executor().spawn(async move {
            diff::read_status(&path).map(|s| s.staged.len() + s.unstaged.len())
        });
        self._status_task = Some(cx.spawn(async move |this, cx| {
            // 读失败时保持 None，伪行只写「Local Changes」，不谎称没有改动
            let count = work.await.ok();
            let _ = this.update(cx, |this, cx| {
                this.change_count = count;
                cx.notify();
            });
        }));
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Load::Loaded(model) = &self.load else {
            return;
        };
        let (Some(commit), Some(repo)) = (
            model.commits.get(ix),
            self.repo.as_ref().and_then(|p| p.to_str()),
        ) else {
            return;
        };
        // 工作区伪行不是提交；它的文件列表在阶段 2 和暂存一起做
        if commit.id == WORKDIR_ID || self.selected.as_deref() == Some(commit.id.as_str()) {
            return;
        }
        let (commit, repo) = (commit.clone(), repo.to_string());
        let branch = model.lane_branches.get(&commit.id).map(format_lane_branch);
        self.selected = Some(commit.id.clone());
        self.detail
            .update(cx, |detail, cx| detail.show(repo, commit, branch, cx));
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let repo_text: SharedString = match &self.repo {
            Some(p) => p.display().to_string().into(),
            None => "未打开仓库".into(),
        };
        div()
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .bg(rgb(theme::TOOLBAR_BG))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .id("open-repo")
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(0x3a3d41))
                    .hover(|s| s.bg(rgb(0x45494e)))
                    .cursor_pointer()
                    .child("打开…")
                    .on_click(cx.listener(|this, _, _window, cx| this.prompt_open(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(theme::META))
                    .child(repo_text),
            )
    }

    /// Tauri 版 `laneCount = Math.max(1, ...lanes) + 1`（GraphView.tsx）：至少两列宽，
    /// 单车道仓库的文字也从 48px 起，和 Tauri 版对齐。
    fn graph_width(model: &GraphModel) -> f32 {
        model.lane_count.clamp(2, MAX_VISIBLE_LANES) as f32 * LANE_WIDTH
    }

    fn row(&self, model: &GraphModel, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let graph_w = Self::graph_width(model);
        let base = div()
            .id(ix)
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(graph_w + 8.))
            .hover(|s| s.bg(rgba(theme::HOVER_BG)));
        let Some(c) = model.commits.get(ix) else {
            return base;
        };
        if ix == 0 && model.head.is_some() {
            return base.child(
                div()
                    .text_color(rgb(theme::WORKDIR))
                    .child(workdir_label(self.change_count)),
            );
        }

        let base = base
            .cursor_pointer()
            .when(self.selected.as_deref() == Some(c.id.as_str()), |d| {
                d.bg(rgba(theme::HOVER_BG))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)));

        let lane = model.rows.get(ix).map(|r| r.lane).unwrap_or(0);
        let lane_rgb = lane_color(lane);
        let is_head = model.is_head(ix);
        let summary: SharedString = text::summary_line(&c.message).to_string().into();

        let mut pills = div()
            .flex()
            .flex_shrink(1.)
            .min_w_0()
            .gap_1()
            .overflow_hidden();
        if model.is_detached_head(ix) {
            pills = pills.child(
                pill("HEAD".into())
                    .bg(rgb(0xffffff))
                    .text_color(rgb(theme::BG))
                    .font_weight(FontWeight::BOLD),
            );
        }
        for p in build_ref_pills(model.pill_refs(ix)) {
            let label = p.label.to_string();
            let el = match p.kind {
                "branch" => pill(label.into())
                    .bg(rgba(lane_tint(lane_rgb, 0.22)))
                    .border_l_4()
                    .border_color(rgb(lane_rgb))
                    .text_color(rgb(0xf0f4f8)),
                "tag" => pill(label.into())
                    .bg(rgba(0xc9a22726))
                    .border_1()
                    .border_color(rgb(0xc9a227))
                    .text_color(rgb(0xe3c85a)),
                _ => pill(label.into())
                    .bg(rgb(0x34383c))
                    .text_color(rgb(0xa8b0b8))
                    .font_weight(FontWeight::NORMAL),
            };
            // \u{FE0E}：按文本字形画，别画成彩色 emoji
            let el = el.when(!p.remotes.is_empty(), |d| {
                d.child(
                    div()
                        .ml(px(5.))
                        .opacity(0.75)
                        .font_weight(FontWeight::NORMAL)
                        .child("\u{2601}\u{FE0E}"),
                )
            });
            let el = match p.gone_upstream {
                Some(up) => {
                    let tip: SharedString = gone_upstream_tooltip(up).into();
                    el.child(
                        div()
                            .ml(px(5.))
                            .opacity(0.75)
                            .italic()
                            .text_size(px(10.))
                            .font_weight(FontWeight::NORMAL)
                            .child("gone"),
                    )
                    .id(SharedString::from(format!("pill-{}", p.key)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .into_any_element()
                }
                None => el.into_any_element(),
            };
            pills = pills.child(el);
        }

        base.when(c.local_only, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("local-only-{ix}")))
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(3.))
                    .bg(rgb(0x4a3d16))
                    .text_color(rgb(0xf0e2b8))
                    .text_size(px(10.))
                    .line_height(px(16.))
                    .child("仅本地")
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "仅本地，不交付。注意：交付流程要到 Phase 3 才会读这条标记。",
                        )
                        .build(window, cx)
                    }),
            )
        })
        .child(
            div()
                .flex_shrink(1.)
                .min_w_0()
                .truncate()
                .when(is_head, |d| {
                    d.font_weight(FontWeight::BOLD).text_color(rgb(0xffffff))
                })
                .child(summary),
        )
        .child(pills)
        .child(
            div()
                .ml_auto()
                .flex_none()
                .flex()
                .gap(px(12.))
                .pr(px(8.))
                .text_size(px(11.))
                .text_color(rgb(theme::META))
                .child(
                    div()
                        .w(px(120.))
                        .truncate()
                        .child(SharedString::from(c.author.clone())),
                )
                .child(
                    div()
                        .w(px(60.))
                        .font_family(theme::MONO_FONT)
                        .text_color(rgb(theme::HASH))
                        .child(SharedString::from(text::short_hash(&c.id))),
                )
                .child(
                    div()
                        .w(px(140.))
                        .child(SharedString::from(text::commit_date_text(c, &self.tz))),
                ),
        )
    }

    fn graph(&self, model: &Rc<GraphModel>, cx: &mut Context<Self>) -> AnyElement {
        let graph_w = Self::graph_width(model);
        let paint_model = model.clone();
        let scroll = self.scroll.clone();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "graph",
                    model.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        let Load::Loaded(model) = &this.load else {
                            return Vec::new();
                        };
                        let model = model.clone();
                        range.map(|ix| this.row(&model, ix, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        // offset.y 是内容相对视口的位移，向下滚时为负
                        let scroll_top = -f32::from(scroll.0.borrow().base_handle.offset().y);
                        paint::paint_graph(&paint_model, bounds, scroll_top, window);
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .w(px(graph_w))
                .h_full(),
            )
            .into_any_element()
    }
}

fn pill(label: SharedString) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(3.))
        .text_size(px(11.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label)
}

fn centered(message: impl Into<SharedString>, color: u32) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(color))
        .child(message.into())
        .into_any_element()
}

impl Render for JkkWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.repo {
            Some(p) => format!(
                "jkk（GPUI 预览） — {}",
                p.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default()
            ),
            None => "jkk（GPUI 预览）".to_string(),
        };
        window.set_window_title(&title);

        let body = match &self.load {
            Load::Idle => centered("点「打开…」选择一个 git 仓库", theme::META),
            Load::Loading => centered("正在读取提交历史…", theme::META),
            Load::Failed(msg) => centered(format!("打不开这个仓库：{msg}"), theme::ERROR),
            Load::Loaded(model) => {
                let state = GraphState {
                    path: self.repo.as_ref().and_then(|p| p.to_str()),
                    loading: false,
                    head_hash: model.head.as_deref().unwrap_or(""),
                    commit_count: model.commits.len(),
                };
                match unborn_graph_hint(state) {
                    Some(hint) => centered(hint, theme::META),
                    None => {
                        let model = model.clone();
                        // v_resizable 的面板是横向 flex，图要自己撑满宽高
                        let graph = div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .child(self.graph(&model, cx));
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(
                                v_resizable("main")
                                    .with_state(&self.split)
                                    .child(resizable_panel().child(graph))
                                    .child(
                                        resizable_panel()
                                            .size(px(380.))
                                            .size_range(px(120.)..px(1600.))
                                            .fixed()
                                            .child(self.detail.clone()),
                                    ),
                            )
                            .into_any_element()
                    }
                }
            }
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::FG))
            .text_size(px(12.))
            .font_family(theme::UI_FONT)
            .child(self.toolbar(cx))
            .child(body)
    }
}

fn main() {
    let repo = std::env::args_os().nth(1).map(PathBuf::from);
    application().with_assets(assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        // 配色写死深色（与 Tauri 版一致），控件的主题也要跟着固定，不随系统变
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::update(cx, |t| {
            t.colors.background = rgb(theme::BG).into();
            t.colors.foreground = rgb(theme::FG).into();
            t.mono_font_family = theme::MONO_FONT.into();
            t.mono_font_size = px(12.);
            // 常显：滚动时才出现的话，被截断的长说明看不出下面还有内容
            t.scrollbar_mode = ScrollbarMode::Always;
        });
        let bounds = Bounds::centered(None, size(px(1400.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let opening = open_window(options, cx, move |_window, cx| {
            cx.new(|cx| JkkWindow::new(repo, cx))
        });
        cx.spawn(async move |_| {
            if let Err(e) = opening.await {
                fatal::exit_with_error(&format!("打不开窗口：{e:#}"));
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
}
