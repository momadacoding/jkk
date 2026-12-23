//! 提交详情面板：信息条、Commit 页、Changes 页（文件树 + diff）。对应 Tauri 版 `CommitDetailView.tsx`。
//!
//! 只读。每一类读取各占一个 `Task` 字段：换提交或换文件时旧任务被替换、随即取消，
//! 所以晚到的旧结果写不回来。已经在跑的读取是同步调用，会在后台跑完，只是结果没人要了。

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::diff::{Diff, DiffLinePosition, DiffMode, DiffSide, DiffState};
use gpui_kit::component::input::Copy as CopyText;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, ResizableState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::diff::{self, DiffData};
use jkk_core::engine::graph::{self, CommitNode};
use jkk_view::commit::detail::{active_file, avatar_letter, diff_scope, rewritten_time};
use jkk_view::commit::file_tree::{
    build_file_tree, visible_rows, RowKind, TreeEntry, TreeNode, TreeRow,
};

use jkk_view::diff::eol::count_changes;
use jkk_view::diff::invisible::Marks;
use jkk_view::diff::position::{nearest, top_row, Row};
use jkk_view::diff::prefs::DiffPrefs;

use crate::prepare::{prepare, prepare_on_demand, Prepared};
use crate::{prefs_file, text, theme};

/// 文件行高。虚拟列表要求每行一样高
const FILE_ROW_HEIGHT: f32 = 20.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Commit,
    Changes,
}

/// 一个提交的改动，连同列表要用的增删行数（读完就在后台算好，渲染时不再数）。
struct Loaded {
    data: DiffData,
    /// 与 `data.files` 一一对应：[照实数, 忽略换行符]。两种都先算好，切开关时不用重数
    counts: Vec<[(usize, usize); 2]>,
}

enum Changes {
    Loading,
    Failed(String),
    Ready(Arc<Loaded>),
}

/// 右侧 diff 窗格
enum Pane {
    Note(SharedString),
    Diff {
        state: Entity<DiffState>,
        rows: Vec<Row>,
        /// 标了不可见字符时用的符号，复制时还原
        marks: Option<Marks>,
    },
}

pub struct DetailView {
    repo: String,
    commit: Option<CommitNode>,
    /// 刚才看的提交已经不在图上，空面板里要说明
    gone: bool,
    branch: Option<String>,
    tz: TimeZone,
    tab: Tab,
    /// 完整说明；没读回来时先显示标题
    message: Option<String>,
    changes: Changes,
    tree: Vec<TreeNode>,
    rows: Rc<Vec<TreeRow>>,
    /// 用户点过的目录。没点过的走默认值，换提交后新出现的目录也就自然有默认状态
    overrides: HashMap<String, bool>,
    /// 用户最后点的文件；换提交后仍保留，新提交里也有它就接着看它
    picked: Option<String>,
    /// 右侧正显示的文件。存下来而不是渲染时现找：几万个文件时每行找一遍要十几毫秒
    active: Option<String>,
    /// 分栏宽度自己拿着：交给控件的话，只要有一帧没画分栏（正在读取、切标签页）就会重置
    split: Entity<ResizableState>,
    prefs: DiffPrefs,
    prefs_path: Option<PathBuf>,
    pane: Pane,
    /// `pane` 里是哪个文件。同一个文件重新准备时先留着旧的，免得每按一个开关闪一下
    pane_path: Option<String>,
    message_scroll: ScrollHandle,
    list_scroll: UniformListScrollHandle,
    tree_scroll: UniformListScrollHandle,
    message_task: Option<Task<()>>,
    changes_task: Option<Task<()>>,
    file_task: Option<Task<()>>,
}

impl DetailView {
    pub fn new(tz: TimeZone, cx: &mut Context<Self>) -> Self {
        let prefs_path = prefs_file::path();
        DetailView {
            prefs: prefs_file::load(prefs_path.as_deref()),
            prefs_path,
            ..Self::empty(tz, cx.new(|_| ResizableState::default()))
        }
    }

    fn empty(tz: TimeZone, split: Entity<ResizableState>) -> Self {
        DetailView {
            repo: String::new(),
            commit: None,
            gone: false,
            branch: None,
            tz,
            tab: Tab::Commit,
            message: None,
            changes: Changes::Loading,
            tree: Vec::new(),
            rows: Rc::default(),
            overrides: HashMap::new(),
            picked: None,
            active: None,
            split,
            prefs: DiffPrefs::default(),
            prefs_path: None,
            pane: Pane::Note("".into()),
            pane_path: None,
            message_scroll: ScrollHandle::new(),
            list_scroll: UniformListScrollHandle::new(),
            tree_scroll: UniformListScrollHandle::new(),
            message_task: None,
            changes_task: None,
            file_task: None,
        }
    }

    /// 换仓库时清空。目录的展开状态也不带到另一个仓库。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        *self = DetailView {
            prefs: self.prefs,
            prefs_path: self.prefs_path.take(),
            ..Self::empty(self.tz.clone(), self.split.clone())
        };
        cx.notify();
    }

    pub fn show(
        &mut self,
        repo: String,
        commit: CommitNode,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = commit.id.clone();
        self.repo = repo.clone();
        self.commit = Some(commit);
        self.gone = false;
        self.branch = branch;
        self.message = None;
        self.changes = Changes::Loading;
        self.active = None;
        self.tree = Vec::new();
        self.rows = Rc::default();
        self.pane = Pane::Note("".into());
        self.pane_path = None;
        self.message_scroll = ScrollHandle::new();
        self.list_scroll = UniformListScrollHandle::new();
        self.tree_scroll = UniformListScrollHandle::new();
        self.message_task = None;
        self.changes_task = None;
        self.file_task = None;
        cx.notify();

        if diff_scope(&id).is_none() {
            self.changes = Changes::Failed("这种节点的改动还不能显示".to_string());
            return;
        }

        // 说明和改动分开读：大提交的 diff 要读几秒，说明不该跟着等
        let work = cx
            .background_executor()
            .spawn(async move { graph::commit_message(&repo, &id) });
        self.message_task = Some(cx.spawn(async move |this, cx| {
            // 读不到就继续显示标题：图上已经有这个提交，标题一定是对的
            if let Ok(message) = work.await {
                let _ = this.update(cx, |this, cx| {
                    this.message = Some(message);
                    cx.notify();
                });
            }
        }));
        self.read_changes(cx);
    }

    #[cfg(feature = "scroll-bench")]
    pub fn show_changes_tab(&mut self, cx: &mut Context<Self>) {
        self.tab = Tab::Changes;
        cx.notify();
    }

    /// diff 顶上那行的行号，证明真的滚动了
    #[cfg(feature = "scroll-bench")]
    pub fn bench_top(&self, cx: &App) -> Option<u32> {
        match &self.pane {
            Pane::Diff { state, .. } => {
                let state = state.read(cx);
                [DiffSide::Original, DiffSide::Modified]
                    .into_iter()
                    .find_map(|side| state.top_visible_line(side))
                    .and_then(|p| u32::try_from(p.line()).ok())
            }
            _ => None,
        }
    }

    /// 看的提交不在图上了。标签页、目录展开和看的文件留着，接着点改写后的提交时还用得上。
    pub fn deselect(&mut self, cx: &mut Context<Self>) {
        self.commit = None;
        self.gone = true;
        self.message_task = None;
        self.changes_task = None;
        self.file_task = None;
        cx.notify();
    }

    /// 刷新后这个提交可能换了分支。
    pub fn set_branch(&mut self, branch: Option<String>, cx: &mut Context<Self>) {
        if self.branch != branch {
            self.branch = branch;
            cx.notify();
        }
    }

    /// 按当前的开关读这个提交的改动。读完之前，已经显示的内容留在原处。
    fn read_changes(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.commit.as_ref().and_then(|c| diff_scope(&c.id)) else {
            return;
        };
        if matches!(self.changes, Changes::Failed(_)) {
            self.changes = Changes::Loading;
        }
        let repo = self.repo.clone();
        let options = self.prefs.backend();
        let work = cx.background_executor().spawn(async move {
            let data = diff::read_diff_with(&repo, scope, &options).map_err(|e| e.message)?;
            let counts = data
                .files
                .iter()
                .map(|f| [false, true].map(|eol| count_changes(&f.hunks, eol)))
                .collect();
            let tree = build_file_tree(data.files.iter().map(|f| TreeEntry {
                path: &f.path,
                status: Some(&f.status),
            }));
            Ok::<_, String>((Loaded { data, counts }, tree))
        });
        self.changes_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((loaded, tree)) => {
                        this.changes = Changes::Ready(Arc::new(loaded));
                        this.tree = tree;
                        this.rebuild_rows();
                        this.open_file(cx);
                    }
                    Err(e) => this.changes = Changes::Failed(e),
                }
                cx.notify();
            });
        }));
    }

    /// 改开关。只有上下文行数和忽略空白要重读，分栏和换行只换画法，其余重新准备当前文件。
    fn set_prefs(&mut self, prefs: DiffPrefs, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.prefs, prefs);
        prefs_file::save(self.prefs_path.as_deref(), prefs);
        if let Pane::Diff { state, .. } = &self.pane {
            state.update(cx, |state, cx| state.set_mode(diff_mode(&prefs), cx));
        }
        if old.backend() != prefs.backend() {
            self.read_changes(cx);
        } else if (old.ignore_eol, old.show_invisibles) != (prefs.ignore_eol, prefs.show_invisibles)
        {
            self.open_file(cx);
        }
        cx.notify();
    }

    /// 只列了文件的大提交，目录默认收起，否则一打开就是几万行
    fn dirs_open_by_default(&self) -> bool {
        !matches!(&self.changes, Changes::Ready(l) if l.data.summary_only)
    }

    fn rebuild_rows(&mut self) {
        let default = self.dirs_open_by_default();
        let overrides = &self.overrides;
        self.rows = Rc::new(visible_rows(&self.tree, &|dir| {
            overrides.get(dir).copied().unwrap_or(default)
        }));
    }

    fn toggle_dir(&mut self, path: String, open: bool, cx: &mut Context<Self>) {
        self.overrides.insert(path, !open);
        self.rebuild_rows();
        cx.notify();
    }

    fn pick(&mut self, path: String, cx: &mut Context<Self>) {
        let changed = self.active.as_deref() != Some(path.as_str());
        // 点的就是正显示的那个也要记住，否则换提交后会跳回更早点过的文件
        self.picked = Some(path);
        if changed {
            self.open_file(cx);
        }
        self.tab = Tab::Changes;
        cx.notify();
    }

    /// 准备当前文件的 diff。转 patch 和解析都在后台：上万行的文件会卡住界面。
    fn open_file(&mut self, cx: &mut Context<Self>) {
        self.file_task = None;
        let Changes::Ready(loaded) = &self.changes else {
            return;
        };
        self.active =
            active_file(&loaded.data.files, self.picked.as_deref()).map(|f| f.path.clone());
        if self.active.is_none() {
            self.pane = Pane::Note("这个提交没有改动".into());
            self.pane_path = None;
            return;
        }
        if self.pane_path != self.active {
            self.pane = Pane::Note("正在读取这个文件的改动…".into());
            self.pane_path = self.active.clone();
        }
        let prefs = self.prefs;
        let loaded = loaded.clone();
        let active = self.active.clone();
        let repo = self.repo.clone();
        let scope = self.commit.as_ref().and_then(|c| diff_scope(&c.id));
        let work = cx.background_executor().spawn(async move {
            let Some(file) = active_file(&loaded.data.files, active.as_deref()) else {
                return Ok(Prepared::Note("没有文本改动"));
            };
            match scope.filter(|_| loaded.data.summary_only) {
                Some(scope) => prepare_on_demand(&repo, &scope, file, &prefs),
                None => prepare(file, &prefs),
            }
        });
        self.file_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.pane = match result {
                    Ok(Prepared::Note(note)) => Pane::Note(note.into()),
                    Ok(Prepared::Files { files, rows, marks }) => {
                        let at = match &this.pane {
                            Pane::Diff { state, rows, .. } => {
                                reading_position(state.read(cx), rows)
                            }
                            Pane::Note(_) => None,
                        };
                        // 准备期间可能又切了分栏，按现在的来
                        let mode = diff_mode(&this.prefs);
                        let state = cx.new(|cx| {
                            // 上下文多少由引擎决定，控件不再折叠
                            let mut state = DiffState::new(files, cx).with_context_lines(None);
                            // 每设一项控件都要把所有行重排一遍，合栏本来就是默认值
                            if mode != state.mode() {
                                state = state.with_mode(mode);
                            }
                            if let Some(at) = at {
                                scroll_near(&mut state, &rows, at, cx);
                            }
                            state
                        });
                        Pane::Diff { state, rows, marks }
                    }
                    Err(e) => Pane::Note(format!("读取改动失败：{e}").into()),
                };
                cx.notify();
            });
        }));
    }

    fn header(&self, commit: &CommitNode) -> impl IntoElement {
        let subject: SharedString = text::summary_line(&commit.message).to_string().into();
        let rewritten = rewritten_time(commit).map(|t| text::time_text(t, &self.tz));
        div()
            .flex_none()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(18.))
                            .rounded(px(3.))
                            .bg(rgb(0x3a6ea5))
                            .text_color(rgb(0xffffff))
                            .text_size(px(11.))
                            .line_height(px(18.))
                            .text_center()
                            .child(avatar_letter(&commit.author)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(0xffffff))
                            .child(commit.author.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT)
                            .text_color(rgb(theme::META))
                            .child(text::short_hash(&commit.id)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(theme::META))
                            .child(text::commit_date_text(commit, &self.tz)),
                    )
                    .when_some(self.branch.clone(), |d, branch| {
                        let tip: SharedString = format!("所在分支：{branch}").into();
                        d.child(
                            div()
                                .id("commit-branch")
                                .flex_shrink(1.)
                                .min_w_0()
                                .max_w(relative(0.4))
                                .truncate()
                                .text_color(rgb(0x8ab4d8))
                                .child(format!("⑂ {branch}"))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                }),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xffffff))
                            .child(subject),
                    ),
            )
            // 说清另一个时间是什么，不然和 git log 对不上时不知道该信哪个
            .when_some(rewritten, |d, t| {
                d.child(
                    div()
                        .id("commit-rewritten")
                        .pl(px(34.))
                        .pb(px(5.))
                        .text_size(px(11.))
                        .text_color(rgb(theme::META))
                        .child(format!("提交时间：{t}"))
                        .tooltip(|window, cx| {
                            Tooltip::new("跟进、rebase、cherry-pick、amend 会把提交时间改成当时；上面显示的是写下提交的时间")
                                .build(window, cx)
                        }),
                )
            })
    }

    fn tab_button(&self, tab: Tab, label: String, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.tab == tab;
        div()
            .id(match tab {
                Tab::Commit => "tab-commit",
                Tab::Changes => "tab-changes",
            })
            .px(px(12.))
            .py(px(6.))
            .border_b_2()
            .border_color(if active {
                rgba(0x4fc3f7ff)
            } else {
                rgba(0x00000000)
            })
            .when(active, |d| d.text_color(rgb(0xffffff)))
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tab = tab;
                cx.notify();
            }))
    }

    fn commit_page(&self, commit: &CommitNode, cx: &mut Context<Self>) -> AnyElement {
        let parents = if commit.parents.is_empty() {
            "(none)".to_string()
        } else {
            commit
                .parents
                .iter()
                .map(|p| text::short_hash(p))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let info = |label: &'static str, value: String| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(2.))
                .child(
                    div()
                        .w(px(70.))
                        .flex_none()
                        .text_size(px(10.))
                        .text_color(rgb(theme::META))
                        .child(label),
                )
                .child(div().font_family(theme::MONO_FONT).child(value))
        };
        let message = self
            .message
            .clone()
            .unwrap_or_else(|| commit.message.clone());
        // 只有标题加粗，正文按普通字重，长说明才好读
        let (title, body) = match message.split_once('\n') {
            Some((title, body)) => (
                title.trim_end().to_string(),
                body.trim_start_matches(['\r', '\n']).to_string(),
            ),
            None => (message, String::new()),
        };
        let files = match &self.changes {
            Changes::Loading => note("正在读取这个提交的改动…"),
            Changes::Failed(e) => note(format!("读取改动失败：{e}")),
            Changes::Ready(l) if l.data.files.is_empty() => note(self.no_files_note()),
            Changes::Ready(l) => div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list(
                        "commit-files",
                        l.data.files.len(),
                        cx.processor(|this, range: Range<usize>, _, cx| {
                            range
                                .filter_map(|ix| this.file_row(ix, cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.list_scroll)
                    .size_full(),
                )
                .vertical_scrollbar(&self.list_scroll)
                .into_any_element(),
        };
        let summary_note = match &self.changes {
            Changes::Ready(l) if l.data.summary_only => Some(format!(
                "这个提交改了 {} 个文件，太多了，没有一次读出改动，也没有统计增删行数；点开哪个文件就读哪个。",
                l.data.files.len()
            )),
            _ => None,
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                // 说明再长也给文件列表留一半高度。滚动条挂在外层，挂在里层会跟着内容滚走
                div()
                    .relative()
                    .flex_none()
                    .max_h(relative(0.5))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(SharedString::from(format!("message-{}", commit.id)))
                            .min_h_0()
                            .track_scroll(&self.message_scroll)
                            .overflow_y_scroll()
                            .p(px(8.))
                            .child(info("SHA", commit.id.clone()))
                            .child(info("PARENTS", parents))
                            .child(
                                div()
                                    .mt(px(8.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xffffff))
                                    .child(title),
                            )
                            .when(!body.is_empty(), |d| d.child(div().mt(px(8.)).child(body))),
                    )
                    .vertical_scrollbar(&self.message_scroll),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .mx(px(8.))
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .flex()
                    .flex_col()
                    .when_some(summary_note, |d, n| d.child(note(n)))
                    .child(files),
            )
            .into_any_element()
    }

    /// Commit 页平铺列表的一行；点它转到 Changes 页看这个文件。
    fn file_row(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Changes::Ready(loaded) = &self.changes else {
            return None;
        };
        let file = loaded.data.files.get(ix)?;
        let counts = loaded.counts.get(ix).copied().unwrap_or_default();
        let (additions, deletions) = counts[usize::from(self.prefs.ignore_eol)];
        let path = file.path.clone();
        Some(
            div()
                .id(ix)
                .h(px(FILE_ROW_HEIGHT))
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .pr(px(16.))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(0x2a2a2a)))
                .child(
                    div()
                        .flex_none()
                        .w(px(13.))
                        .text_center()
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(status_style(&file.status).1))
                        .child(status_style(&file.status).0),
                )
                .child(div().flex_1().min_w_0().truncate().child(file.path.clone()))
                // 没读内容就没有行数，写 +0/-0 会让人以为文件没改
                .when(!loaded.data.summary_only, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(rgb(theme::META))
                            .child(format!("+{additions}/-{deletions}")),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.pick(path.clone(), cx)))
                .into_any_element(),
        )
    }

    fn changes_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let narrowed = match &self.changes {
            Changes::Loading => {
                return div()
                    .child(self.toolbar(cx))
                    .child(note("正在读取这个提交的改动…"))
                    .into_any_element()
            }
            // 工具栏照样在：可能就是开关调成了读不出来的样子，得能在这里调回去
            Changes::Failed(e) => {
                return div()
                    .child(self.toolbar(cx))
                    .child(note(format!("读取改动失败：{e}")))
                    .into_any_element()
            }
            // 忽略空白时，只改了空白的提交一个文件都没有，同样要能调回去
            Changes::Ready(l) if l.data.files.is_empty() => {
                return div()
                    .when(self.prefs.ignore_whitespace, |d| d.child(self.toolbar(cx)))
                    .child(note(self.no_files_note()))
                    .into_any_element()
            }
            Changes::Ready(l) => l.data.context_narrowed,
        };
        let tree = div()
            .relative()
            .size_full()
            .child(
                uniform_list(
                    "file-tree",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        let rows = this.rows.clone();
                        range
                            .filter_map(|ix| Some(this.tree_row(ix, rows.get(ix)?, cx)))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.tree_scroll)
                .size_full(),
            )
            .vertical_scrollbar(&self.tree_scroll);
        let pane = match &self.pane {
            Pane::Note(n) => note(n.clone()),
            Pane::Diff { state, marks, .. } => {
                let diff = Diff::new(state)
                    // 目录默认收起时，选中的文件多半藏在里面，得在 diff 上方写明是哪个
                    .header_visible(!self.dirs_open_by_default())
                    .soft_wrap(self.prefs.wrap)
                    .size_full();
                div()
                    .size_full()
                    // 画出来的符号不能进剪贴板：赶在控件自己的复制之前，还原后再写
                    .when_some(*marks, |d, marks| {
                        let state = state.clone();
                        d.capture_action(move |_: &CopyText, _, cx| {
                            let text = state.read(cx).selected_text(cx);
                            if text.is_empty() {
                                cx.propagate();
                            } else {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    marks.restore(&text),
                                ));
                            }
                        })
                    })
                    .child(diff)
                    .into_any_element()
            }
        };
        let pane = div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.toolbar(cx))
            .when(narrowed, |d| {
                d.child(
                    note("这次的改动文件太多，上下文按默认 3 行显示；「整个文件」和调大的上下文只在文件不多时生效")
                        ,
                )
            })
            .child(div().flex_1().min_h_0().child(pane));
        div()
            .flex_1()
            .min_h_0()
            .child(
                h_resizable("commit-changes")
                    .with_state(&self.split)
                    .child(
                        resizable_panel()
                            .size(px(380.))
                            .size_range(px(160.)..px(900.))
                            .fixed()
                            .child(tree),
                    )
                    .child(resizable_panel().child(pane)),
            )
            .into_any_element()
    }

    fn no_files_note(&self) -> &'static str {
        if self.prefs.ignore_whitespace {
            "没有文本改动（忽略空白开着，只改了空白的文件不显示）"
        } else {
            "这个提交没有改动"
        }
    }

    /// 一排开关，与 Tauri 版 `DiffToolbar` 相同；那边是图标，这里用文字。
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.prefs;
        let context = |n: Option<u32>| n.map(|context_lines| DiffPrefs { context_lines, ..p });
        let separator = || div().w(px(1.)).h(px(14.)).mx(px(3.)).bg(rgb(theme::BORDER));
        let tools = [
            Tool {
                id: "diff-eol",
                label: "EOL",
                tip: "忽略换行符改动（CRLF / LF）".into(),
                on: p.ignore_eol,
                next: Some(DiffPrefs {
                    ignore_eol: !p.ignore_eol,
                    ..p
                }),
            },
            Tool {
                id: "diff-whitespace",
                label: "空白",
                tip: "忽略空白改动".into(),
                on: p.ignore_whitespace,
                next: Some(DiffPrefs {
                    ignore_whitespace: !p.ignore_whitespace,
                    ..p
                }),
            },
            Tool {
                id: "diff-invisibles",
                label: "¶",
                tip: "显示空格、制表符和行尾 CR".into(),
                on: p.show_invisibles,
                next: Some(DiffPrefs {
                    show_invisibles: !p.show_invisibles,
                    ..p
                }),
            },
            Tool {
                id: "diff-wrap",
                label: "换行",
                tip: "自动换行".into(),
                on: p.wrap,
                next: Some(DiffPrefs { wrap: !p.wrap, ..p }),
            },
        ];
        let less = Tool {
            id: "diff-less",
            label: "−",
            tip: format!("减少上下文（当前 {} 行）", p.context_lines).into(),
            on: false,
            next: context(p.less_context()),
        };
        let more = Tool {
            id: "diff-more",
            label: "+",
            tip: format!("增加上下文（当前 {} 行）", p.context_lines).into(),
            on: false,
            next: context(p.more_context()),
        };
        let full = Tool {
            id: "diff-full",
            label: "整个文件",
            tip: "显示整个文件".into(),
            on: p.full_file,
            next: Some(DiffPrefs {
                full_file: !p.full_file,
                ..p
            }),
        };
        let split = Tool {
            id: "diff-split",
            label: "分栏",
            tip: "左右分栏".into(),
            on: p.split,
            next: Some(DiffPrefs {
                split: !p.split,
                ..p
            }),
        };
        let count = if p.full_file {
            "全部".to_string()
        } else {
            p.context_lines.to_string()
        };
        let buttons: Vec<_> = tools.into_iter().map(|t| self.tool(t, cx)).collect();
        div()
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(2.))
            .px(px(6.))
            .py(px(3.))
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .text_size(px(11.))
            .children(buttons)
            .child(separator())
            .child(self.tool(less, cx))
            .child(
                div()
                    .min_w(px(24.))
                    .text_center()
                    .text_color(rgb(theme::META))
                    .child(count),
            )
            .child(self.tool(more, cx))
            .child(self.tool(full, cx))
            .child(separator())
            .child(self.tool(split, cx))
    }

    fn tool(&self, tool: Tool, cx: &mut Context<Self>) -> AnyElement {
        let tip = tool.tip;
        div()
            .id(tool.id)
            .flex_none()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(3.))
            .map(|d| match (tool.next.is_some(), tool.on) {
                (false, _) => d.text_color(rgb(0x5a5a5a)),
                (_, true) => d.bg(rgb(0x37414d)).text_color(rgb(0xffffff)),
                (_, false) => d.text_color(rgb(0xaaaaaa)),
            })
            .child(tool.label)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when_some(tool.next, |d, next| {
                d.cursor_pointer()
                    .when(!tool.on, |d| d.hover(|s| s.bg(rgb(0x2a2a2a))))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_prefs(next, cx)))
            })
            .into_any_element()
    }

    fn tree_row(&self, ix: usize, row: &TreeRow, cx: &mut Context<Self>) -> AnyElement {
        let path = row.path.clone();
        let base = div()
            .id(ix)
            .h(px(FILE_ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + row.depth as f32 * 14.))
            .pr(px(6.))
            .cursor_pointer();
        let name = div().min_w_0().truncate().child(row.name.clone());
        match &row.kind {
            RowKind::Dir { open } => {
                let open = *open;
                base.hover(|s| s.bg(rgb(0x2a2a2a)))
                    .child(
                        div()
                            .flex_none()
                            .w(px(10.))
                            .text_size(px(9.))
                            .text_color(rgb(theme::META))
                            .child(if open { "▼" } else { "▶" }),
                    )
                    .child(name.text_color(rgb(0xd9b45b)))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_dir(path.clone(), open, cx)),
                    )
                    .into_any_element()
            }
            RowKind::File { status } => {
                let selected = self.active.as_deref() == Some(row.path.as_str());
                base.when(selected, |d| d.bg(rgb(0x37414d)))
                    .when(!selected, |d| d.hover(|s| s.bg(rgb(0x2a2a2a))))
                    // 折叠箭头的位置留空，同层的名字才对得齐
                    .child(div().flex_none().w(px(10.)))
                    .when_some(status.as_deref(), |d, status| {
                        let (label, color) = status_style(status);
                        d.child(
                            div()
                                .flex_none()
                                .size(px(13.))
                                .rounded(px(2.))
                                .bg(rgb(color))
                                .text_color(rgb(theme::BG))
                                .text_size(px(10.))
                                .line_height(px(13.))
                                .font_weight(FontWeight::BOLD)
                                .text_center()
                                .child(label),
                        )
                    })
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(path.clone(), cx)))
                    .into_any_element()
            }
        }
    }
}

impl Render for DetailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme::BG));
        let Some(commit) = self.commit.clone() else {
            return root.child(note(if self.gone {
                "刚才看的提交已经不在图上了（可能被改写，或所在的分支已删除）。点一个提交继续看"
            } else {
                "点一个提交，查看它的说明和改动"
            }));
        };
        let changes_label = match &self.changes {
            Changes::Ready(l) if !l.data.files.is_empty() => {
                format!("Changes ({})", l.data.files.len())
            }
            _ => "Changes".to_string(),
        };
        let page = match self.tab {
            Tab::Commit => self.commit_page(&commit, cx),
            Tab::Changes => self.changes_page(cx),
        };
        root.child(
            div()
                .flex_none()
                .flex()
                .gap(px(2.))
                .px(px(8.))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(self.tab_button(Tab::Commit, "Commit".to_string(), cx))
                .child(self.tab_button(Tab::Changes, changes_label, cx)),
        )
        .child(self.header(&commit))
        .child(page)
    }
}

/// 工具栏上的一个按钮；`next` 是按下后的开关，为 None 时按钮禁用。
struct Tool {
    id: &'static str,
    label: &'static str,
    tip: SharedString,
    on: bool,
    next: Option<DiffPrefs>,
}

fn diff_mode(prefs: &DiffPrefs) -> DiffMode {
    if prefs.split {
        DiffMode::Split
    } else {
        DiffMode::Unified
    }
}

/// 视口顶上的那一行；还停在最上面时为 None，重新准备后也该停在最上面。
fn reading_position(state: &DiffState, rows: &[Row]) -> Option<Row> {
    let line = |side| {
        state
            .top_visible_line(side)
            .and_then(|p| u32::try_from(p.line()).ok())
    };
    top_row(rows, line(DiffSide::Original), line(DiffSide::Modified))
}

/// 滚到原来那一行；收窄上下文后它可能不在了，就找离得最近的。
fn scroll_near(state: &mut DiffState, rows: &[Row], at: Row, cx: &mut Context<DiffState>) {
    let Some(path) = state.files().first().map(|f| f.path().clone()) else {
        return;
    };
    let position = nearest(rows, at).and_then(|row| match (row.new, row.old) {
        (Some(line), _) => Some((DiffSide::Modified, line)),
        (None, old) => Some((DiffSide::Original, old?)),
    });
    if let Some((side, line)) = position {
        state.scroll_to_line(DiffLinePosition::new(path, side, line as usize), cx);
    }
}

fn note(message: impl Into<SharedString>) -> AnyElement {
    div()
        .flex_none()
        .p(px(8.))
        .text_color(rgb(theme::META))
        .child(message.into())
        .into_any_element()
}

/// 状态角标的字形与配色（`FileTree.tsx` 的 `STATUS_MARK`）。
fn status_style(status: &str) -> (&'static str, u32) {
    match status {
        "added" => ("+", 0x81c784),
        "deleted" => ("−", 0xe57373),
        "renamed" => ("R", 0x64b5f6),
        "copied" => ("C", 0x64b5f6),
        "conflicted" => ("!", 0xba68c8),
        _ => ("M", 0xe5a341),
    }
}
