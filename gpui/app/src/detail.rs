//! 提交详情面板：上面是说明，下面左边一列文件、右边 diff。对应 Tauri 版 `CommitDetailView.tsx`。
//!
//! 只读。每一类读取各占一个 `Task` 字段：换提交或换文件时旧任务被替换、随即取消，
//! 所以晚到的旧结果写不回来。已经在跑的读取是同步调用，会在后台跑完，只是结果没人要了。

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::diff::{self, DiffData};
use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::graph::{self, CommitNode};
use jkk_core::engine::svn_rev_changes::{svn_rev_changes, SvnRevChanges};
use jkk_core::engine::tree;
use jkk_view::commit::detail::{active_file, avatar_letter, diff_scope, rewritten_time};
use jkk_view::commit::file_tree::{
    build_file_tree, visible_rows, RowKind, TreeEntry, TreeNode, TreeRow,
};

use jkk_view::diff::eol::count_changes;
use jkk_view::diff::prefs::DiffPrefs;
use jkk_view::graph::svn::{Gap, SvnNode};
use jkk_view::history::{target_for_commit, target_for_svn};

use crate::browse::Browser;
use crate::diff_pane::{self, DiffPane, PrefsStore, Shown};
use crate::file_menu::{FileAsk, FileMenu, Tools};
use crate::icons::icon;
use crate::measure::width_probe;
use crate::panes::{self, Fixed, Pane};
use crate::prepare::{prepare, prepare_from_server, prepare_on_demand, server_error, Prepared};
use crate::{text, theme};

/// 文件行高。虚拟列表要求每行一样高
pub const FILE_ROW_HEIGHT: f32 = 20.;

/// 面板窄于这个宽度，文件和 diff 就上下叠：再左右排，diff 一行放不下几个字
const STACK_BELOW: f32 = 480.;

/// 从服务器列出来的文件不多于这些时，目录默认展开
const OPEN_DIRS_UP_TO: usize = 500;

/// 选中一个 revision 后等一会儿再去问服务器：按着方向键一路翻过去时，不该每个都问一遍
const SERVER_DELAY: Duration = Duration::from_millis(250);

pub enum DetailEvent {
    /// 点了父提交，要在图上选中它
    Reveal(String),
    /// 详情在右边和在下面之间换
    Move,
    /// 文件的右键菜单里选了一项
    File(FileAsk),
}

/// 要看的东西。
pub struct Subject {
    pub commit: CommitNode,
    pub branch: Option<String>,
    /// 看的是 stash。它不在图上，要标明
    pub stash: bool,
    /// 看的是 SVN 的一个 revision
    pub svn: Option<SvnNode>,
    /// 看的是收进这个 SVN 节点的本地提交，要能回去
    pub owner: Option<String>,
}

impl Subject {
    pub fn new(commit: CommitNode) -> Self {
        Subject {
            commit,
            branch: None,
            stash: false,
            svn: None,
            owner: None,
        }
    }
}

/// 一个提交的改动，连同列表要用的增删行数（读完就在后台算好，渲染时不再数）。
struct Loaded {
    data: DiffData,
    /// 与 `data.files` 一一对应：[照实数, 忽略换行符]。两种都先算好，切开关时不用重数
    counts: Vec<[(usize, usize); 2]>,
    /// 路径 → 在 `data.files` 里的下标。文件树按路径找行数
    index: HashMap<String, usize>,
    /// 这些是从 SVN 服务器读来的
    server: Option<SvnRevChanges>,
}

/// 改动从哪里读。
#[derive(Clone, PartialEq, Eq)]
enum Source {
    /// 本机的 git 仓库
    Scope(String),
    /// SVN 服务器上的这个 revision
    Server(u64),
}

/// 读出改动并排好文件树。在后台跑。
fn load(repo: &str, source: Source, prefs: &DiffPrefs) -> Result<(Loaded, Vec<TreeNode>), String> {
    let (data, server) = match source {
        Source::Scope(scope) => {
            let read = diff::read_diff_with(repo, scope, &prefs.backend());
            (read.map_err(|e| e.message)?, None)
        }
        Source::Server(rev) => {
            let changes = svn_rev_changes(repo, rev).map_err(|e| server_error(&e))?;
            (changes.data.clone(), Some(changes))
        }
    };
    let counts = data
        .files
        .iter()
        .map(|f| [false, true].map(|eol| count_changes(&f.hunks, eol)))
        .collect();
    let paths = data.files.iter().enumerate();
    let index = paths.map(|(ix, f)| (f.path.clone(), ix)).collect();
    let tree = build_file_tree(data.files.iter().map(|f| TreeEntry {
        path: &f.path,
        status: Some(&f.status),
    }));
    let loaded = Loaded {
        data,
        counts,
        index,
        server,
    };
    Ok((loaded, tree))
}

/// 说明下面看什么。换提交后留在原来那页
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Changes,
    Files,
}

enum Changes {
    Loading,
    Failed(String),
    Ready(Arc<Loaded>),
}

pub struct DetailView {
    repo: String,
    commit: Option<CommitNode>,
    /// 刚才看的提交已经不在图上，空面板里要说明
    gone: bool,
    branch: Option<String>,
    tz: TimeZone,
    stash: bool,
    svn: Option<SvnNode>,
    owner: Option<String>,
    /// 本机算得出改动时，也从服务器读全部文件。点过之后，看别的 revision 也这样
    all_files: bool,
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
    split: Pane<Fixed>,
    /// 上下叠时文件那一块的高度
    stack: Pane<Fixed>,
    stacked: bool,
    /// 这个面板在图的下面，不在右边。由主窗口定
    pub below: bool,
    /// 当前的开关；`prefs_store` 变了才跟着变，好比出这次改的是哪一个
    prefs: DiffPrefs,
    prefs_store: Entity<PrefsStore>,
    pane: Entity<DiffPane>,
    tab: Tab,
    browser: Entity<Browser>,
    message_scroll: ScrollHandle,
    tree_scroll: UniformListScrollHandle,
    message_task: Option<Task<()>>,
    changes_task: Option<Task<()>>,
}

impl DetailView {
    pub fn new(tz: TimeZone, prefs_store: Entity<PrefsStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&prefs_store, |this: &mut Self, store, cx| {
            let prefs = store.read(cx).get();
            this.prefs_changed(prefs, cx);
        })
        .detach();
        let pane = cx.new(|cx| DiffPane::new(prefs_store.clone(), cx));
        let browser = cx.new(Browser::new);
        cx.subscribe(&browser, |_, _, ask: &FileAsk, cx| {
            cx.emit(DetailEvent::File(ask.clone()));
        })
        .detach();
        let split = Pane::<Fixed>::new(&panes::COMMIT_FILES, cx);
        let stack = Pane::<Fixed>::new(&panes::COMMIT_FILES_STACKED, cx);
        Self::empty(
            tz,
            split,
            stack,
            prefs_store.read(cx).get(),
            prefs_store,
            pane,
            browser,
        )
    }

    fn empty(
        tz: TimeZone,
        split: Pane<Fixed>,
        stack: Pane<Fixed>,
        prefs: DiffPrefs,
        prefs_store: Entity<PrefsStore>,
        pane: Entity<DiffPane>,
        browser: Entity<Browser>,
    ) -> Self {
        DetailView {
            repo: String::new(),
            commit: None,
            gone: false,
            branch: None,
            tz,
            stash: false,
            svn: None,
            owner: None,
            all_files: false,
            message: None,
            changes: Changes::Loading,
            tree: Vec::new(),
            rows: Rc::default(),
            overrides: HashMap::new(),
            picked: None,
            active: None,
            split,
            stack,
            stacked: false,
            below: false,
            prefs,
            prefs_store,
            pane,
            tab: Tab::Changes,
            browser,
            message_scroll: ScrollHandle::new(),
            tree_scroll: UniformListScrollHandle::new(),
            message_task: None,
            changes_task: None,
        }
    }

    /// 换仓库时清空。目录的展开状态也不带到另一个仓库。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.pane.update(cx, |pane, cx| pane.clear(cx));
        *self = Self::empty(
            self.tz.clone(),
            self.split.clone(),
            self.stack.clone(),
            self.prefs,
            self.prefs_store.clone(),
            self.pane.clone(),
            self.browser.clone(),
        );
        cx.notify();
    }

    pub fn show(&mut self, repo: String, subject: Subject, cx: &mut Context<Self>) {
        let id = subject.commit.id.clone();
        self.stash = subject.stash;
        self.svn = subject.svn;
        self.owner = subject.owner;
        self.repo = repo.clone();
        self.commit = Some(subject.commit);
        self.gone = false;
        self.branch = subject.branch;
        self.message = None;
        self.changes = Changes::Loading;
        self.active = None;
        self.tree = Vec::new();
        self.rows = Rc::default();
        self.pane.update(cx, |pane, cx| pane.clear(cx));
        self.message_scroll = ScrollHandle::new();
        self.tree_scroll = UniformListScrollHandle::new();
        self.message_task = None;
        self.changes_task = None;
        cx.notify();

        if self.svn.is_some() {
            // 说明已经是完整的，只剩改动要读
            self.read_changes_after(SERVER_DELAY, cx);
            return;
        }
        self.browser.update(cx, |browser, cx| {
            browser.set_commit(repo.clone(), id.clone(), cx);
            if self.tab == Tab::Files {
                browser.show(None, cx);
            }
        });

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

    /// 看的提交不在图上了。目录展开和看的文件留着，接着点改写后的提交时还用得上。
    pub fn deselect(&mut self, cx: &mut Context<Self>) {
        self.commit = None;
        self.gone = true;
        self.message_task = None;
        self.changes_task = None;
        cx.notify();
    }

    /// 刷新后还是这个提交，但它的处境可能变了：换了分支、交付了、父提交成了 SVN 节点，
    /// 或者这个 revision 的内容后来在本机记下了，改动从算不出变成能看。
    pub fn renew(&mut self, subject: Subject, cx: &mut Context<Self>) {
        let before = self.source();
        self.commit = Some(subject.commit);
        self.branch = subject.branch;
        self.svn = subject.svn;
        self.owner = subject.owner;
        if self.source() != before {
            self.reload(cx);
        }
        cx.notify();
    }

    /// 改动从哪里读；不是能看改动的东西时为 None。
    fn source(&self) -> Option<Source> {
        let Some(svn) = &self.svn else {
            let commit = self.commit.as_ref()?;
            return diff_scope(&commit.id).map(Source::Scope);
        };
        // 本机前后两版都记过就不用联网
        let local = svn.diff_scope().filter(|_| !self.all_files);
        Some(local.map_or(Source::Server(svn.rev), Source::Scope))
    }

    /// 在「只看 git 管理的」和「从服务器读全部」之间换。
    fn show_all_files(&mut self, all: bool, cx: &mut Context<Self>) {
        self.all_files = all;
        // 正看着的文件两边都有的话接着看它
        if self.active.is_some() {
            self.picked.clone_from(&self.active);
        }
        self.reload(cx);
    }

    /// 重新读，先清掉显示着的。
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.changes = Changes::Loading;
        self.active = None;
        self.pane.update(cx, |pane, cx| pane.clear(cx));
        self.read_changes(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub fn parents(&self) -> Vec<String> {
        self.commit.iter().flat_map(|c| c.parents.clone()).collect()
    }

    /// 按当前的开关读这个提交的改动。读完之前，已经显示的内容留在原处。
    fn read_changes(&mut self, cx: &mut Context<Self>) {
        self.read_changes_after(Duration::ZERO, cx);
    }

    /// 同上；要问服务器的话，先等 `delay`。
    fn read_changes_after(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(source) = self.source() else {
            self.changes_task = None;
            return;
        };
        if matches!(self.changes, Changes::Failed(_)) {
            self.changes = Changes::Loading;
        }
        let repo = self.repo.clone();
        let prefs = self.prefs;
        let delay = match source {
            Source::Server(_) => delay,
            Source::Scope(_) => Duration::ZERO,
        };
        self.changes_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let work = cx
                .background_executor()
                .spawn(async move { load(&repo, source, &prefs) });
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

    /// 开关变了。只有上下文行数和忽略空白要重读，分栏和换行由面板自己换画法，其余重新准备当前文件。
    fn prefs_changed(&mut self, prefs: DiffPrefs, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.prefs, prefs);
        // 从服务器列的文件和开关无关，只有打开的那个要重读
        let listed = matches!(&self.changes, Changes::Ready(l) if l.server.is_some());
        if old.backend() != prefs.backend() && !listed {
            self.read_changes(cx);
        } else if (old.backend(), old.ignore_eol, old.show_invisibles)
            != (prefs.backend(), prefs.ignore_eol, prefs.show_invisibles)
        {
            self.open_file(cx);
        }
        cx.notify();
    }

    /// 只列了文件的大提交，目录默认收起，否则一打开就是几万行
    fn dirs_open_by_default(&self) -> bool {
        match &self.changes {
            Changes::Ready(l) if l.server.is_some() => l.data.files.len() <= OPEN_DIRS_UP_TO,
            Changes::Ready(l) => !l.data.summary_only,
            _ => true,
        }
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
        // 没读出来的再点一次就再读一次
        let changed = self.active.as_deref() != Some(path.as_str()) || self.pane.read(cx).failed;
        // 点的就是正显示的那个也要记住，否则换提交后会跳回更早点过的文件
        self.picked = Some(path);
        if changed {
            self.open_file(cx);
        }
        cx.notify();
    }

    /// 把当前文件交给 diff 面板。
    fn open_file(&mut self, cx: &mut Context<Self>) {
        let Changes::Ready(loaded) = &self.changes else {
            return;
        };
        self.active =
            active_file(&loaded.data.files, self.picked.as_deref()).map(|f| f.path.clone());
        let Some(active) = self.active.clone() else {
            self.pane
                .update(cx, |pane, cx| pane.note("这个提交没有改动", cx));
            return;
        };
        let listed = active_file(&loaded.data.files, Some(&active));
        let from = loaded.server.as_ref().zip(listed).and_then(|(_, file)| {
            let old = file.old_path.as_ref()?;
            Some(match file.status.as_str() {
                "renamed" => format!("原来是 {old}"),
                _ => format!("从 {old} 复制来的"),
            })
        });
        let options = Shown {
            // 目录默认收起时，选中的文件多半藏在里面，得在 diff 上方写明是哪个
            header: !self.dirs_open_by_default(),
            notice: from.map(SharedString::from).or_else(|| loaded.data.context_narrowed.then_some(
                "这次的改动文件太多，上下文按默认 3 行显示；「整个文件」和调大的上下文只在文件不多时生效".into(),
            )),
            block: None,
        };
        let loaded = loaded.clone();
        let repo = self.repo.clone();
        let source = self.source();
        let key = active.clone();
        let read = move |prefs: &DiffPrefs| {
            let Some(file) = active_file(&loaded.data.files, Some(&active)) else {
                return Ok(Prepared::Note("没有文本改动"));
            };
            match (&loaded.server, source) {
                (Some(changes), _) => prepare_from_server(&repo, changes, file, prefs),
                (None, Some(Source::Scope(scope))) if loaded.data.summary_only => {
                    prepare_on_demand(&repo, &scope, file, prefs)
                }
                _ => prepare(file, prefs),
            }
        };
        self.pane
            .update(cx, |pane, cx| pane.show(key, options, read, cx));
    }

    /// diff 顶上那行的行号，证明真的滚动了
    #[cfg(feature = "scroll-bench")]
    pub fn bench_top(&self, cx: &App) -> Option<u32> {
        self.pane.read(cx).top_line(cx)
    }

    /// 说明、谁写的、什么时候、父提交。说明再长也只占一截，自己滚。
    fn header(&self, commit: &CommitNode, cx: &mut Context<Self>) -> Div {
        let rewritten = rewritten_time(commit).map(|t| text::time_text(t, &self.tz));
        let message = self
            .message
            .clone()
            .unwrap_or_else(|| commit.message.clone());
        let hidden = self.svn.as_ref().is_some_and(|s| s.time_unknown)
            && commit.author.is_empty()
            && message.is_empty();
        // 三样全空是 SVN 把它藏起来了，不说清楚会以为数据坏了
        let message = if hidden {
            "SVN 只返回了 revision 号\n没有作者、时间和说明。常见原因是它改的路径你没有读权限。"
                .to_string()
        } else {
            message
        };
        // 只有标题加粗，正文按普通字重，长说明才好读
        let (title, body) = match message.split_once('\n') {
            Some((title, body)) => (
                title.trim_end().to_string(),
                body.trim_start_matches(['\r', '\n']).trim_end().to_string(),
            ),
            None => (message, String::new()),
        };
        div()
            .relative()
            .flex_none()
            .max_h(relative(0.4))
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .id(SharedString::from(format!("message-{}", commit.id)))
                    .min_h_0()
                    .track_scroll(&self.message_scroll)
                    .overflow_y_scroll()
                    .px(px(14.))
                    .py(px(10.))
                    .child(
                        div()
                            // 右上角是换位置的按钮
                            .pr(px(30.))
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(!body.is_empty(), |d| {
                        d.child(
                            div()
                                .mt(px(6.))
                                .line_height(px(19.))
                                .text_color(rgb(theme::MID))
                                .child(body),
                        )
                    })
                    .child(self.byline(commit, cx))
                    .children(self.delivery(commit, cx))
                    // 说清另一个时间是什么，不然和 git log 对不上时不知道该信哪个
                    .when_some(rewritten, |d, t| {
                        d.child(
                            div()
                                .id("commit-rewritten")
                                .mt(px(4.))
                                .text_size(px(11.))
                                .text_color(rgb(theme::META))
                                .child(format!("提交时间：{t}"))
                                .tooltip(|window, cx| {
                                    Tooltip::new("跟进、rebase、cherry-pick、amend 会把提交时间改成当时；上面显示的是写下提交的时间")
                                        .build(window, cx)
                                }),
                        )
                    }),
            )
            .vertical_scrollbar(&self.message_scroll)
            .child(self.move_button(cx))
    }

    /// 和 SVN 交付有关的一栏：收进这个 revision 的本地提交，或回到收着它的 revision。
    fn delivery(&self, commit: &CommitNode, cx: &mut Context<Self>) -> Option<Div> {
        let link = |id: &str, text: String, cx: &mut Context<Self>| {
            let id = id.to_string();
            div()
                .id(SharedString::from(format!("delivered-{id}")))
                .truncate()
                .text_color(rgb(theme::ACCENT))
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(text)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(DetailEvent::Reveal(id.clone()));
                }))
                .test_support()
        };
        let column = div().mt(px(8.)).flex().flex_col().gap(px(3.));
        if let Some(owner) = &self.owner {
            let text = format!("← 已经交付，收在 {} 里", text::short_hash(owner));
            return Some(column.child(link(owner, text, cx)));
        }
        let list = self.svn.as_ref()?.delivered_note(&commit.message);
        if list.is_empty() {
            return None;
        }
        let title = match list.len() {
            1 => "来自本地提交：".to_string(),
            n => format!("包含 {n} 个本地提交："),
        };
        let rows: Vec<_> = list
            .iter()
            .map(|c| {
                let text = format!("{}  {}", text::short_hash(&c.id), c.message);
                link(&c.id, text, cx)
            })
            .collect();
        let title = div().text_color(rgb(theme::META)).child(title);
        Some(column.child(title).children(rows))
    }

    /// 本机算不出这个 revision 的改动时，说缺的是哪一头。
    fn gap_note(&self, commit: &CommitNode) -> Option<String> {
        let svn = self.svn.as_ref()?;
        let missing = match svn.gap()? {
            Gap::Own => svn.rev.to_string(),
            Gap::First => return Some("这是最早的一个 revision，前面没有可以对比的。".to_string()),
            Gap::Previous => match commit.parents.first() {
                Some(p) => text::short_hash(p).trim_start_matches('r').to_string(),
                None => {
                    return Some("更早的 SVN 历史还没有加载，算不出这一版改了什么。".to_string())
                }
            },
        };
        let more = if svn.delivered_note(&commit.message).is_empty() {
            ""
        } else {
            "\n上面的本地提交可以点开，看各自的改动。"
        };
        Some(format!(
            "本机没有记下 r{missing} 的内容，算不出 r{} 改了什么。{more}",
            svn.rev
        ))
    }

    fn byline(&self, commit: &CommitNode, cx: &mut Context<Self>) -> Div {
        let (id, full) = match &self.svn {
            Some(svn) => (
                format!("r{}", svn.rev),
                "点一下复制 revision 号".to_string(),
            ),
            None => {
                let id = commit.id.clone();
                (id.clone(), format!("{id}\n点一下复制完整提交号"))
            }
        };
        let full = SharedString::from(full);
        let what = if self.svn.is_some() {
            " revision 号"
        } else {
            "提交号"
        };
        let date = match &self.svn {
            Some(svn) => text::svn_date_text(commit, svn, &self.tz),
            None => text::commit_date_text(commit, &self.tz),
        };
        let parent_label = match self.svn {
            Some(_) => "上一个",
            None => "父提交",
        };
        div()
            .mt(px(8.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(4.))
            .text_color(rgb(theme::META))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(18.))
                            .rounded_full()
                            .bg(rgb(theme::ACCENT))
                            .text_color(rgb(theme::ON_ACCENT))
                            .text_size(px(10.))
                            .line_height(px(18.))
                            .text_center()
                            .child(avatar_letter(&commit.author)),
                    )
                    .child(
                        div()
                            .text_color(rgb(theme::FG))
                            .child(text::author_text(commit)),
                    ),
            )
            .when(self.stash, |d| {
                d.child(
                    div()
                        .px(px(6.))
                        .rounded(px(4.))
                        .bg(rgb(theme::RAISED))
                        .text_color(rgb(theme::WARN))
                        .text_size(px(11.))
                        .line_height(px(18.))
                        .child("Stash"),
                )
            })
            .child(date)
            .child(
                div()
                    .id("commit-hash")
                    .font_family(theme::MONO_FONT)
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(theme::FG)))
                    .child(text::short_hash(&commit.id))
                    .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                    .on_click(move |_, _, cx| {
                        crate::copied::copy(what, id.clone(), cx);
                    }),
            )
            .when_some(self.branch.clone(), |d, branch| {
                let tip: SharedString = format!("所在分支：{branch}").into();
                d.child(
                    div()
                        .id("commit-branch")
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .min_w_0()
                        .max_w(relative(0.6))
                        .text_color(rgb(theme::ACCENT))
                        .child(icon(IconName::GitBranch, 12.))
                        .child(div().min_w_0().truncate().child(branch))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                )
            })
            .when(!commit.parents.is_empty(), |d| {
                d.child(div().flex().gap(px(6.)).child(parent_label).children(
                    commit.parents.iter().map(|p| {
                        let id = p.clone();
                        div()
                            .id(SharedString::from(format!("parent-{p}")))
                            .font_family(theme::MONO_FONT)
                            .text_color(rgb(theme::ACCENT))
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(text::short_hash(p))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(DetailEvent::Reveal(id.clone()));
                            }))
                    }),
                ))
            })
    }

    fn move_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, tip) = if self.below {
            (IconName::PanelRight, "详情放到右边")
        } else {
            (IconName::PanelBottom, "详情放到下面")
        };
        div()
            .id("move-detail")
            .absolute()
            .top(px(8.))
            // 让开滚动条
            .right(px(14.))
            .p(px(5.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_color(rgb(theme::META))
            .hover(|s| s.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG)))
            .child(icon(name, 15.))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailEvent::Move)))
    }

    /// 列出来的文件；还没读到、算不出时为 None。
    #[cfg(test)]
    pub fn files(&self) -> Option<Vec<String>> {
        match &self.changes {
            Changes::Ready(l) => Some(l.data.files.iter().map(|f| f.path.clone()).collect()),
            _ => None,
        }
    }

    /// 点开一个文件，像用鼠标点它那样。
    #[cfg(test)]
    pub fn click_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.pick(path.to_string(), cx);
    }

    #[cfg(test)]
    pub fn pane_text(&self, cx: &App) -> String {
        self.pane.read(cx).text()
    }

    /// 读改动失败的原因。
    #[cfg(test)]
    pub fn failure(&self) -> Option<&str> {
        match &self.changes {
            Changes::Failed(e) => Some(e),
            _ => None,
        }
    }

    /// 右键菜单里文件历史看不看得了。
    #[cfg(test)]
    pub fn history_of(&self, path: &str) -> Option<Result<(), &'static str>> {
        Some(self.menu_for(path)?.history?.map(|_| ()))
    }

    #[cfg(test)]
    pub fn browser(&self) -> Entity<Browser> {
        self.browser.clone()
    }

    fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.tab, tab) != tab && tab == Tab::Files {
            // 从改动里接着看同一个文件的全文
            let file = self.active.clone();
            self.browser.update(cx, |b, cx| b.show(file, cx));
        }
        cx.notify();
    }

    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let changes = match &self.changes {
            Changes::Ready(l) => format!("改动 {}", l.data.files.len()),
            _ => "改动".to_string(),
        };
        let tab = |id: &'static str, label: String, tab: Tab, cx: &mut Context<Self>| {
            let on = self.tab == tab;
            div()
                .id(id)
                .px(px(10.))
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .map(|d| {
                    if on {
                        d.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG))
                    } else {
                        d.text_color(rgb(theme::META))
                            .hover(|s| s.text_color(rgb(theme::FG)))
                    }
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.show_tab(tab, cx)))
                .test_support()
        };
        div()
            .flex_none()
            .flex()
            .gap(px(4.))
            .px(px(10.))
            .py(px(5.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(tab("tab-changes", changes, Tab::Changes, cx))
            .child(tab("tab-files", "文件树".to_string(), Tab::Files, cx))
    }

    fn changes_page(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.changes {
            Changes::Loading => {
                return div()
                    .child(diff_pane::toolbar(&self.prefs_store, cx))
                    .child(note(match self.source() {
                        Some(Source::Server(rev)) => format!("正在问 SVN 服务器 r{rev} 改了什么…"),
                        _ => "正在读取这个提交的改动…".to_string(),
                    }))
                    .into_any_element()
            }
            // 工具栏照样在：可能就是开关调成了读不出来的样子，得能在这里调回去
            Changes::Failed(e) => {
                if matches!(self.source(), Some(Source::Server(_))) {
                    return self.server_failed(e, cx);
                }
                return div()
                    .child(diff_pane::toolbar(&self.prefs_store, cx))
                    .child(note(format!("读取改动失败：{e}")))
                    .into_any_element();
            }
            // 忽略空白时，只改了空白的提交一个文件都没有，同样要能调回去
            Changes::Ready(l) if l.data.files.is_empty() => {
                return div()
                    .when(self.prefs.ignore_whitespace && l.server.is_none(), |d| {
                        d.child(diff_pane::toolbar(&self.prefs_store, cx))
                    })
                    .child(note(match &l.server {
                        Some(changes) => no_server_files_note(changes),
                        None => self.no_files_note().to_string(),
                    }))
                    .into_any_element()
            }
            Changes::Ready(_) => {}
        }
        let summary_note = match &self.changes {
            Changes::Ready(l) if l.data.summary_only && l.server.is_none() => Some(format!(
                "这个提交改了 {} 个文件，太多了，没有一次读出改动，也没有统计增删行数；点开哪个文件就读哪个。",
                l.data.files.len()
            )),
            _ => None,
        };
        let list = uniform_list(
            "file-tree",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let rows = this.rows.clone();
                range
                    .filter_map(|ix| Some(this.tree_row(ix, rows.get(ix)?, cx)))
                    .collect::<Vec<_>>()
            }),
        );
        let files = div()
            .size_full()
            .flex()
            .flex_col()
            // 文件数写在标签上
            .pt(px(4.))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list.track_scroll(&self.tree_scroll).size_full())
                    .vertical_scrollbar(&self.tree_scroll),
            );
        let diff = resizable_panel().child(self.pane.clone());
        let (split, pane) = if self.stacked {
            (v_resizable("commit-changes-stacked"), &self.stack)
        } else {
            (h_resizable("commit-changes"), &self.split)
        };
        let split = split
            .with_state(&pane.state)
            .child(pane.panel(cx).child(files))
            .child(diff);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(summary_note.map(note))
            .child(div().flex_1().min_h_0().child(split))
            .into_any_element()
    }

    /// 问服务器没问到。本机为什么也算不出来，一并说清。
    fn server_failed(&self, error: &str, cx: &mut Context<Self>) -> AnyElement {
        let rev = self.svn.as_ref().map_or(0, |s| s.rev);
        let local = self.commit.as_ref().and_then(|c| self.gap_note(c));
        div()
            .child(note(format!(
                "没能从 SVN 服务器读到 r{rev} 的改动：{error}"
            )))
            .children(local.map(note))
            .child(div().px(px(8.)).child(link(
                "svn-changes-retry",
                "再读一次",
                cx.listener(|this, _, _, cx| this.reload(cx)),
            )))
            .into_any_element()
    }

    /// 改动上面的一行：看的是哪些文件、从哪来，以及换另一种看法。
    fn svn_line(&self, commit: &CommitNode, cx: &mut Context<Self>) -> Option<AnyElement> {
        let svn = self.svn.as_ref()?;
        let (text, switch) = match self.source()? {
            Source::Scope(_) => {
                let base = commit.parents.first().map(|p| text::short_hash(p));
                let base = base.map(|p| format!("相对 {p} 的变化，"));
                let text = format!("{}只含 git 管理的文件。", base.unwrap_or_default());
                (text, Some(("看全部文件", true)))
            }
            Source::Server(_) => {
                let local = svn.diff_scope().is_some();
                let read = match &self.changes {
                    Changes::Ready(l) => l.server.as_ref().and_then(server_line),
                    _ => None,
                };
                // 正在读、没读到、没有文件时下面另有说明，但回去看本机的那一版不能没有路
                let text = match read {
                    Some(text) => text,
                    None if local => "从 SVN 服务器读全部文件。".to_string(),
                    None => return None,
                };
                (text, local.then_some(("只看 git 管理的", false)))
            }
        };
        let switch = switch.map(|(label, all)| {
            let go = cx.listener(move |this, _, _, cx| this.show_all_files(all, cx));
            link("svn-all-files", label, go)
        });
        let line = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .gap_x(px(10.))
            .p(px(8.))
            .text_color(rgb(theme::META))
            .child(text)
            .children(switch);
        Some(line.into_any_element())
    }

    fn no_files_note(&self) -> &'static str {
        if self.prefs.ignore_whitespace {
            "没有文本改动（忽略空白开着，只改了空白的文件不显示）"
        } else if self.svn.is_some() {
            "git 管理的文件没有改动"
        } else {
            "这个提交没有改动"
        }
    }

    /// 这个文件增删几行。大提交没读内容，也就没有：写 +0 会让人以为没改。
    fn count(&self, path: &str) -> Option<(usize, usize)> {
        let Changes::Ready(loaded) = &self.changes else {
            return None;
        };
        if loaded.data.summary_only {
            return None;
        }
        let ix = *loaded.index.get(path)?;
        let counts = loaded.counts.get(ix)?;
        Some(counts[usize::from(self.prefs.ignore_eol)])
    }

    fn tree_row(&self, ix: usize, row: &TreeRow, cx: &mut Context<Self>) -> AnyElement {
        let path = row.path.clone();
        let selected = self.active.as_deref() == Some(row.path.as_str());
        let base = file_row(ix, row, selected);
        match row.kind {
            RowKind::Dir { open } => base
                .on_click(
                    cx.listener(move |this, _, _, cx| this.toggle_dir(path.clone(), open, cx)),
                )
                .into_any_element(),
            RowKind::File { .. } => base
                .children(
                    self.count(&row.path)
                        .map(|(added, deleted)| line_counts(added, deleted)),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.pick(path.clone(), cx)))
                .test_support()
                .context_menu(self.file_menu(row.path.clone(), cx))
                .into_any_element(),
        }
    }

    fn file_menu(
        &self,
        path: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        move |menu, window, cx| {
            let found = this.update(cx, |this, cx| {
                // 右键点的和右边显示的是同一个文件，免得对着甲的菜单看着乙的改动
                this.pick(path.clone(), cx);
                this.menu_for(&path)
            });
            let Ok(Some(shared)) = found else { return menu };
            let (send, copied) = (this.clone(), path.clone());
            let menu = shared.fill(menu, window, cx, move |ask, cx| {
                let _ = send.update(cx, |_, cx| cx.emit(DetailEvent::File(ask)));
            });
            menu.item(PopupMenuItem::new("复制路径").on_click(move |_, _, cx| {
                crate::copied::copy("路径", copied.clone(), cx);
            }))
        }
    }

    fn menu_for(&self, path: &str) -> Option<FileMenu> {
        let (Changes::Ready(loaded), Some(commit)) = (&self.changes, &self.commit) else {
            return None;
        };
        let file = loaded.data.files.get(*loaded.index.get(path)?)?;
        let deleted = file.status == "deleted";
        if loaded.server.is_some() {
            let svn = self.svn.as_ref()?;
            let history = if tree::has_file(&self.repo, "HEAD", path) {
                Ok(target_for_svn(path, svn, deleted))
            } else {
                Err("git 现在没有管这个文件")
            };
            // 外部对比要两个 git 版本，这里没有
            return Some(FileMenu {
                path: path.to_string(),
                history: Some(history),
                tools: Tools::None,
            });
        }
        let (file, old_file) = (path.to_string(), file.old_path.clone());
        let (history, target) = match &self.svn {
            Some(svn) => {
                let target = DiffTarget::Range {
                    from: svn.diff_base.clone()?,
                    to: svn.baseline.clone()?,
                    file,
                    old_file,
                };
                (target_for_svn(path, svn, deleted), target)
            }
            None => {
                let target = DiffTarget::Commit {
                    oid: commit.id.clone(),
                    file,
                    old_file,
                };
                (target_for_commit(path, &commit.id, deleted), target)
            }
        };
        Some(FileMenu {
            path: path.to_string(),
            history: Some(Ok(history)),
            tools: Tools::Diff(target),
        })
    }
}

/// 文件树的一行：折叠箭头或状态角标，加名字。右边的行数和点击由各页自己加。
pub fn file_row(ix: usize, row: &TreeRow, selected: bool) -> Stateful<Div> {
    let base = div()
        .id(ix)
        .h(px(FILE_ROW_HEIGHT))
        .w_full()
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(px(8. + row.depth as f32 * 12.))
        // 让开滚动条
        .pr(px(14.))
        .cursor_pointer();
    let name = div().flex_1().min_w_0().truncate().child(row.name.clone());
    match &row.kind {
        RowKind::Dir { open } => {
            let arrow = if *open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            base.hover(|s| s.bg(rgba(theme::HOVER_BG)))
                .child(icon(arrow, 11.).text_color(rgb(theme::META)))
                .child(name.text_color(rgb(theme::META)))
        }
        RowKind::File { status } => base
            .when(selected, |d| d.bg(rgba(theme::SELECTED_BG)))
            .when(!selected, |d| d.hover(|s| s.bg(rgba(theme::HOVER_BG))))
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
            .child(name),
    }
}

impl EventEmitter<DetailEvent> for DetailView {}

impl Render for DetailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let probe = width_probe(cx.weak_entity(), |this: &mut Self, width| {
            let stacked = width < STACK_BELOW;
            std::mem::replace(&mut this.stacked, stacked) != stacked
        });
        let root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme::BG))
            .child(probe);
        let Some(commit) = self.commit.clone() else {
            let text = if self.gone {
                "刚才看的提交已经不在图上了（可能被改写，或所在的分支已删除）。点一个提交继续看"
            } else {
                "点一个提交，查看它的说明和改动"
            };
            return root
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(px(40.))
                        .text_color(rgb(theme::META))
                        .child(text),
                )
                .child(self.move_button(cx));
        };
        let root = root.child(self.header(&commit, cx));
        // SVN 的 revision 不是 git 提交，没有树可看
        if self.svn.is_some() {
            let line = self.svn_line(&commit, cx);
            return root.children(line).child(self.changes_page(cx));
        }
        let page = match self.tab {
            Tab::Changes => self.changes_page(cx),
            Tab::Files => {
                let stacked = self.stacked;
                self.browser.update(cx, |b, _| b.stacked = stacked);
                let page = div().flex_1().min_h_0();
                page.child(self.browser.clone()).into_any_element()
            }
        };
        root.child(self.tabs(cx)).child(page)
    }
}

/// 一行里能点的字。
fn link(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .text_color(rgb(theme::ACCENT))
        .cursor_pointer()
        .hover(|s| s.underline())
        .child(label)
        .on_click(on_click)
        .test_support()
}

/// 从服务器读来的文件上面那一行。一个文件都没有时不写，下面会说明。
fn server_line(changes: &SvnRevChanges) -> Option<String> {
    let files = changes.data.files.len();
    if files == 0 {
        return None;
    }
    let mut line = format!("从 SVN 服务器读的，改了 {files} 个文件。");
    if changes.outside > 0 {
        line.push_str(&format!(
            "另有 {} 处在 jkk 没有管的目录里。",
            changes.outside
        ));
    }
    Some(line)
}

fn no_server_files_note(changes: &SvnRevChanges) -> String {
    let rev = changes.rev;
    if changes.hidden {
        format!("服务器没有说 r{rev} 改了哪些文件，常见原因是你没有读权限。")
    } else if changes.dirs > 0 {
        let more = match changes.outside {
            0 => String::new(),
            n => format!("另有 {n} 处在 jkk 没有管的目录里。"),
        };
        format!("r{rev} 在这里只改了目录本身（新建空目录，或目录的 SVN 属性），没有改文件。{more}")
    } else if changes.outside > 0 {
        format!(
            "r{rev} 改的 {} 处都在 jkk 没有管的目录里。",
            changes.outside
        )
    } else {
        format!("r{rev} 没有改 jkk 管的目录里的文件。")
    }
}

/// 增删行数。没有的那边不写。
pub fn line_counts(added: usize, deleted: usize) -> Div {
    let part = |sign, n: usize, color| {
        (n > 0).then(|| div().text_color(rgb(color)).child(format!("{sign}{n}")))
    };
    div()
        .flex_none()
        .flex()
        .gap(px(5.))
        .text_size(px(10.))
        .children(part("+", added, theme::ADDED))
        .children(part("−", deleted, theme::DELETED))
}

pub fn note(message: impl Into<SharedString>) -> AnyElement {
    div()
        .flex_none()
        .p(px(8.))
        .text_color(rgb(theme::META))
        .child(message.into())
        .into_any_element()
}

/// 状态角标的字形与配色（`FileTree.tsx` 的 `STATUS_MARK`）。
pub fn status_style(status: &str) -> (&'static str, u32) {
    match status {
        "added" => ("+", theme::ADDED),
        "deleted" => ("−", theme::DELETED),
        "renamed" => ("R", theme::MERGED),
        "copied" => ("C", theme::MERGED),
        "conflicted" => ("!", theme::ERROR),
        _ => ("M", theme::WARN),
    }
}
