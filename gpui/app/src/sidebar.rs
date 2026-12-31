//! 侧边栏：分支、tag、worktree、stash。对应 Tauri 版 `BranchView`、`TagView`、`WorktreeView`、`StashView`。
//!
//! refs 用读图时那一份，其余的自己读。这里只管显示和点了什么，动作交给主窗口。

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::refs::RefPointer;
use jkk_core::engine::stash::{self, StashEntry};
use jkk_core::engine::{repo, svn_follow, upstream, worktree};
use jkk_core::vcs::{self, Capabilities, RepoKind};
use jkk_view::changes::sync::{Landed, Sync};
use jkk_view::graph::model::GraphModel;
use jkk_view::graph::paths::lane_color;
use jkk_view::graph::pending::not_in;
use jkk_view::graph::ref_pills::{gone_upstream_tooltip, short_ref_name};
use jkk_view::refs::prs::{Badge, PrIndex, Variant};
use jkk_view::sidebar::rows::{self, is_open, lit_keys, Fold, Folds, Info, Row, RowKind};

use crate::ask::OpenMenu;
use crate::checkout::Target;
use crate::icons::icon;
use crate::ops::{Op, StashRef};
use crate::{copied, prefs_file, theme};

const LINE: f32 = 26.;

pub enum SidebarEvent {
    /// 单击：在图上定位，或看 stash 的内容。不动仓库
    Select(Rc<Row>),
    /// 不用再问什么，直接做
    Do(Op),
    /// 会触发合并：先查 merge driver
    Merge(Op),
    /// 要先填名字，或先确认
    Ask(Ask),
    /// 在标签页里打开那个 worktree
    OpenWorktree(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// 从哪条本地分支开；None 是当前 HEAD
    NewBranch(Option<String>),
    Rename(String),
    Delete(String),
    DeleteRemote(String),
    NewWorktree,
    DeleteWorktree {
        name: String,
        worktree: String,
    },
}

pub struct Sidebar {
    /// 当前仓库，以及读取的先后。这里从不写
    sync: Sync,
    info: Option<Info>,
    read_error: Option<String>,
    graph: Option<Rc<GraphModel>>,
    /// 用户点过的收起与展开。换仓库也留着
    folds: Folds,
    /// 筛选框。换仓库时清空：留着的话，新仓库像是少了分支
    filter: Entity<InputState>,
    /// 分支最新那个提交所在车道的颜色：侧边栏和图上的线认得出是同一条
    colors: HashMap<String, u32>,
    /// 当前分支还没推到上游的提交
    pending: HashSet<String>,
    rows: Vec<Rc<Row>>,
    /// 亮着的行
    lit: Vec<String>,
    /// 上一次单击的行。两次点击之间列表可能刷新过，双击要确认点的是同一行
    last_click: Option<String>,
    scroll: UniformListScrollHandle,
    menu: OpenMenu,
    /// 鼠标在行尾的按钮上。这时收起整行的说明，不然它盖住按钮自己的
    on_button: bool,
    prs: Rc<PrIndex>,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

/// 在后台线程调用。
pub(crate) fn read(path: &str) -> Result<Info, String> {
    let capabilities = vcs::backend_for(path)
        .map_err(|e| e.message)?
        .capabilities();
    let head = repo::open(path).map_err(|e| e.message)?.head;
    Ok(Info {
        // 游离时引擎给的就是 "HEAD"
        head: Some(head).filter(|h| h != "HEAD"),
        worktrees: if capabilities.worktrees {
            worktree::read_worktrees(path).map_err(|e| e.message)
        } else {
            Ok(Vec::new())
        },
        stashes: stash::list(path).map_err(|e| e.message),
        // 只用来画标记，读不出来就不画；检出前会再查一遍
        behind_baseline: if vcs::detect_repo_kind(path) == RepoKind::SvnHybrid {
            svn_follow::branches_behind(path).unwrap_or_default()
        } else {
            Vec::new()
        },
        // 只用来标出还没推的提交，读不出来就不标
        upstream: upstream::read(path).ok().and_then(|u| u.upstream),
        capabilities,
    })
}

impl Sidebar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("筛选分支、标签"));
        cx.subscribe(&filter, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.last_click = None;
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                this.rebuild(cx);
            }
        })
        .detach();
        Sidebar {
            sync: Sync::default(),
            info: None,
            read_error: None,
            graph: None,
            folds: prefs_file::layout().folds(),
            filter,
            colors: HashMap::new(),
            pending: HashSet::new(),
            rows: Vec::new(),
            lit: Vec::new(),
            last_click: None,
            scroll: UniformListScrollHandle::new(),
            menu: OpenMenu::default(),
            on_button: false,
            prs: Rc::default(),
        }
    }

    pub fn set_repo(&mut self, repo: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |filter, cx| filter.set_value("", window, cx));
        self.sync.open(repo);
        self.info = None;
        self.read_error = None;
        self.graph = None;
        self.colors.clear();
        self.pending.clear();
        self.lit.clear();
        self.last_click = None;
        self.prs = Rc::default();
        self.scroll = UniformListScrollHandle::new();
        self.rebuild(cx);
        self.refresh(cx);
    }

    /// 图读回来了：分支和 tag 用它的。
    pub fn set_graph(&mut self, graph: Rc<GraphModel>, cx: &mut Context<Self>) {
        let tips: HashSet<&str> = graph.refs.iter().map(|r| r.hash.as_str()).collect();
        let lanes = graph.commits.iter().zip(&graph.rows);
        self.colors = lanes
            .filter(|(c, _)| tips.contains(c.id.as_str()))
            .map(|(c, row)| (c.id.clone(), lane_color(row.lane)))
            .collect();
        self.graph = Some(graph);
        self.rebuild(cx);
    }

    /// 重读。正在读时不另起一个，读完再补一次。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.sync.repo().map(str::to_string) else {
            return;
        };
        let Some(ticket) = self.sync.begin_read() else {
            return;
        };
        let work = cx.background_executor().spawn(async move { read(&path) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let again = match this.sync.end_read(ticket) {
                    Landed::Ignore => return,
                    Landed::Reread => true,
                    Landed::Use { again } => again,
                };
                match result {
                    Ok(info) => {
                        this.info = Some(info);
                        this.read_error = None;
                    }
                    // 已经有的留着：git 正在写的那一瞬间读不到是常事
                    Err(e) => this.read_error = Some(e),
                }
                this.rebuild(cx);
                if again {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    pub fn set_prs(&mut self, prs: Rc<PrIndex>, cx: &mut Context<Self>) {
        self.prs = prs;
        cx.notify();
    }

    /// 还没读到时为 None。
    pub fn capabilities(&self) -> Option<Capabilities> {
        self.info.as_ref().map(|i| i.capabilities)
    }

    /// 当前分支；游离 HEAD、还没读到时为 None。
    pub fn head(&self) -> Option<String> {
        self.info.as_ref()?.head.clone()
    }

    /// 当前分支的 ref；游离 HEAD、还没读到时为 None。
    pub fn current(&self) -> Option<&RefPointer> {
        let found = self.info.as_ref().zip(self.graph.as_ref());
        found.and_then(|(info, g)| rows::current_branch(info, &g.refs))
    }

    /// 当前分支领先、落后上游几个。
    pub fn ahead_behind(&self) -> (usize, usize) {
        self.current()
            .map_or((0, 0), |r| (r.ahead.unwrap_or(0), r.behind.unwrap_or(0)))
    }

    /// 在当前分支上、还没推到上游。
    pub fn is_pending(&self, id: &str) -> bool {
        self.pending.contains(id)
    }

    /// 这个提交在图上的颜色。只有分支、标签指着的提交查得到。
    pub fn color_at(&self, hash: &str) -> Option<u32> {
        self.colors.get(hash).copied()
    }

    /// 已有的 worktree 目录名、本地分支名：新建 worktree 时不能重。
    pub fn names(&self) -> (Vec<String>, Vec<String>) {
        let trees = self.info.as_ref().and_then(|i| i.worktrees.as_ref().ok());
        let refs = self.graph.as_ref().map_or(&[][..], |g| &g.refs);
        (
            trees.map_or(Vec::new(), |t| t.iter().map(|w| w.name.clone()).collect()),
            refs.iter()
                .filter_map(|r| r.name.strip_prefix("refs/heads/"))
                .map(str::to_string)
                .collect(),
        )
    }

    pub fn refs(&self) -> &[RefPointer] {
        self.graph.as_ref().map_or(&[], |g| &g.refs)
    }

    pub fn worktrees(&self) -> &[worktree::Worktree] {
        let trees = self.info.as_ref().and_then(|i| i.worktrees.as_ref().ok());
        trees.map_or(&[], Vec::as_slice)
    }

    pub fn stash(&self, hash: &str) -> Option<&StashEntry> {
        let stashes = self.info.as_ref()?.stashes.as_ref().ok()?;
        stashes.iter().find(|s| s.hash == hash)
    }

    /// 这个 stash 可能还在。列表没读出来时不当它没了。
    pub fn may_have_stash(&self, hash: &str) -> bool {
        let unread = self.info.as_ref().is_none_or(|i| i.stashes.is_err());
        unread || self.stash(hash).is_some()
    }

    /// 图跟到了这条 ref 上：只亮它。
    pub fn light(&mut self, key: String, cx: &mut Context<Self>) {
        self.lit = vec![key];
        cx.notify();
    }

    /// 用户在图上选了别的：侧边栏里亮着的那行不再是正在看的。
    pub fn unlight(&mut self, cx: &mut Context<Self>) {
        if !self.lit.is_empty() {
            self.lit.clear();
            cx.notify();
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        // 按钮所在的那一行可能没了，等不到「移开」
        self.on_button = false;
        cx.notify();
        self.pending = match (&self.info, &self.graph) {
            (Some(info), Some(g)) => {
                let ours = rows::current_branch(info, &g.refs);
                // 上游在图上才算得出：太旧的上游没有读进来
                let theirs = info.upstream.as_ref();
                let theirs = theirs.and_then(|up| {
                    let same =
                        |r: &&RefPointer| r.kind == "remote" && short_ref_name(&r.name) == up;
                    g.refs.iter().find(same)
                });
                ours.zip(theirs)
                    .map(|(ours, theirs)| not_in(&g.commits, &ours.hash, &theirs.hash))
                    .unwrap_or_default()
            }
            _ => HashSet::new(),
        };
        let filter = self.filter.read(cx).value();
        self.rows = match (&self.info, &self.graph, self.sync.repo()) {
            (Some(info), Some(g), Some(repo)) => {
                rows::build(info, &g.refs, &g.commits, repo, &self.folds, &filter)
                    .into_iter()
                    .map(Rc::new)
                    .collect()
            }
            _ => Vec::new(),
        };
    }

    fn toggle(&mut self, fold: Fold, cx: &mut Context<Self>) {
        let stashes = self
            .info
            .as_ref()
            .and_then(|i| i.stashes.as_ref().ok())
            .map_or(0, Vec::len);
        let open = is_open(&self.folds, fold, stashes);
        self.folds.insert(fold, !open);
        prefs_file::update_layout(|l| l.set_fold(fold, !open));
        self.rebuild(cx);
    }

    fn row_clicked(&mut self, row: &Rc<Row>, event: &ClickEvent, cx: &mut Context<Self>) {
        if let RowKind::Head { fold, .. } = row.kind {
            self.last_click = None;
            // 筛选时分区总是展开的，点了也看不出变化
            if !self.filter.read(cx).value().trim().is_empty() {
                return;
            }
            return self.toggle(fold, cx);
        }
        let twice = event.click_count() == 2 && self.last_click.as_ref() == Some(&row.key);
        if twice {
            self.last_click = None;
            if let Some(event) = double_click(row) {
                cx.emit(event);
            }
            return;
        }
        self.last_click = Some(row.key.clone());
        let refs = self.graph.as_ref().map_or(&[][..], |g| &g.refs);
        let trees = self
            .info
            .as_ref()
            .and_then(|i| i.worktrees.as_deref().ok())
            .unwrap_or(&[]);
        self.lit = lit_keys(row, refs, trees);
        cx.emit(SidebarEvent::Select(row.clone()));
        cx.notify();
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let row = self.rows.get(ix)?.clone();
        let base = div()
            // 用 key 认行：按下到松开之间刷新了，也不会点到新来的那一行
            .id(SharedString::from(row.key.clone()))
            .group("row")
            .relative()
            .size_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .pr(px(10.))
            .rounded(px(6.))
            .text_color(rgb(theme::MID));
        // 高亮不顶到两边。右边多让一点，滚动条不压着数字
        let line = |el: AnyElement| {
            let line = div().h(px(LINE)).w_full().pl(px(8.)).pr(px(14.));
            line.child(el).into_any_element()
        };
        let base = match &row.kind {
            RowKind::Empty => {
                let text = div().text_color(rgb(theme::META)).child(row.label.clone());
                return Some(line(base.pl(px(24.)).child(text).into_any_element()));
            }
            RowKind::Group => {
                let el = base
                    .pl(px(10.))
                    .text_color(rgb(theme::META))
                    .child(icon(IconName::Folder, 13.))
                    .child(div().min_w_0().truncate().child(row.label.clone()));
                return Some(line(el.into_any_element()));
            }
            RowKind::Error => {
                let text = row.label.clone();
                let el = base
                    .pl(px(24.))
                    .text_color(rgb(theme::ERROR))
                    .child(div().min_w_0().truncate().child(text.clone()))
                    .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx));
                return Some(line(el.into_any_element()));
            }
            _ => base.cursor_pointer().on_click(cx.listener({
                let row = row.clone();
                move |this, event, _, cx| this.row_clicked(&row, event, cx)
            })),
        };
        let name = div().min_w_0().truncate().child(row.shown().to_string());
        if let RowKind::Head { fold, count, open } = row.kind {
            let count = count.map(|n| n.to_string());
            let arrow = if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            return Some(line(
                base.pl(px(4.))
                    .gap(px(6.))
                    .text_color(rgb(theme::META))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.text_color(rgb(theme::FG)))
                    .child(icon(arrow, 12.))
                    .child(name)
                    .children(count.map(|n| small(n, false).font_weight(FontWeight::NORMAL)))
                    .when_some(create(fold), |d, (id, tip, ask)| {
                        d.child(
                            div()
                                .id(id)
                                .ml_auto()
                                .p(px(4.))
                                .mr(px(-6.))
                                .rounded(px(5.))
                                .hover(|s| s.bg(rgba(theme::HOVER_BG)))
                                .child(icon(IconName::Plus, 13.))
                                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    // 不拦的话，这一下还会把分区收起来
                                    cx.stop_propagation();
                                    this.last_click = None;
                                    cx.emit(SidebarEvent::Ask(ask.clone()));
                                })),
                        )
                    })
                    .test_support()
                    .into_any_element(),
            ));
        }
        let lit = self.lit.contains(&row.key);
        let current = matches!(
            row.kind,
            RowKind::Branch { current: true, .. } | RowKind::Worktree { current: true, .. }
        );
        let dot = |hash: &str| {
            let color = rgb(self.color_at(hash).unwrap_or(theme::DISABLED));
            // 当前分支是空心的大圈，和图上的 HEAD 一样
            let d = div()
                .size(px(if current { 12. } else { 8. }))
                .rounded_full();
            let d = if current {
                d.border_3().border_color(color)
            } else {
                d.bg(color)
            };
            d.into_any_element()
        };
        let mark = match &row.kind {
            RowKind::Branch { hash, .. } => dot(hash),
            RowKind::Tag { .. } => icon(IconName::Tag, 13.).into_any_element(),
            RowKind::Worktree { .. } => icon(IconName::FolderTree, 13.).into_any_element(),
            RowKind::Stash { .. } => icon(IconName::Archive, 13.).into_any_element(),
            _ => icon(IconName::GitBranch, 13.).into_any_element(),
        };
        let pr = match &row.kind {
            RowKind::Branch { hash, .. } => self.prs.badge(&row.key, hash),
            _ => None,
        };
        let mut tip = tooltip(&row);
        if let Some(pr) = &pr {
            tip.push_str("\n\n");
            tip.push_str(&pr.tooltip);
        }
        let tip = SharedString::from(tip);
        let el = base
            .pl(px(if row.folded > 0 { 24. } else { 8. }))
            .map(|d| {
                if lit {
                    d.bg(rgba(theme::SELECTED_BG)).text_color(rgb(theme::FG))
                } else {
                    d.hover(|s| s.bg(rgba(theme::HOVER_BG)))
                }
            })
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .flex()
                    .justify_center()
                    .text_color(rgb(if lit { theme::MID } else { theme::META }))
                    .child(mark),
            )
            .when_some(stash_index(&row), |d, ix| d.child(small(ix, lit)))
            .child(name.when(current, |d| {
                d.font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::FG))
            }))
            .children(pr.as_ref().map(|pr| pr_badge(pr, lit)))
            .children(badges(&row, lit))
            .when(!self.menu.is_open() && !self.on_button, |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            });
        let items = menu_items(&row);
        let el = el.children(self.quick(&row, &items, cx));
        if items.is_empty() {
            return Some(line(el.into_any_element()));
        }
        let menu = self.menu(items, cx);
        Some(line(el.context_menu(menu).into_any_element()))
    }

    /// 鼠标移上去才出现的按钮，浮在行尾：不占地方，出现时名字也不挪。
    fn quick(
        &self,
        row: &Row,
        items: &[MenuItem],
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let picked = quick(row, items);
        if picked.is_empty() || self.menu.is_open() {
            return None;
        }
        let session = self.sync.session();
        let buttons = picked.into_iter().map(|(id, name, item)| {
            let (this, action) = (cx.weak_entity(), item.action.clone());
            let tip = SharedString::from(item.label.clone());
            div()
                .id(id)
                .p(px(4.))
                .rounded(px(5.))
                .text_color(rgb(theme::MID))
                .hover(|s| {
                    s.bg(rgb(theme::RAISED_HOVER))
                        .text_color(rgb(if id == "delete" {
                            theme::ERROR
                        } else {
                            theme::FG
                        }))
                })
                .child(icon(name, 13.))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |event: &ClickEvent, _, cx| {
                    // 不拦的话，这一下还会选中这一行
                    cx.stop_propagation();
                    // 双击的第二下：第一条已经删掉，这时落在顶上来的下一条上
                    if event.click_count() > 1 {
                        return;
                    }
                    let _ = this.update(cx, |this, _| this.last_click = None);
                    perform(&this, session, &action, cx);
                })
                .test_support()
        });
        Some(
            div()
                .id("quick")
                .absolute()
                .right(px(3.))
                .flex()
                .rounded(px(5.))
                .bg(rgb(theme::RAISED))
                .invisible()
                .group_hover("row", |s| s.visible())
                .on_hover(cx.listener(|this, on: &bool, _, cx| {
                    this.on_button = *on;
                    cx.notify();
                }))
                .children(buttons),
        )
    }

    fn menu_opened(&mut self, menu: &Entity<PopupMenu>, cx: &mut Context<Self>) {
        let closed = cx.subscribe(menu, |this, _, _: &DismissEvent, cx| {
            this.menu.closed();
            cx.notify();
        });
        self.menu.opened(menu, closed);
        // 菜单开着时按钮收起，等不到「移开」
        self.on_button = false;
        cx.notify();
    }

    fn menu(
        &self,
        items: Vec<MenuItem>,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        let session = self.sync.session();
        move |menu, _, cx| {
            let opened = cx.entity();
            let _ = this.update(cx, |this, cx| this.menu_opened(&opened, cx));
            items.iter().fold(menu, |menu, item| {
                let (this, action) = (this.clone(), item.action.clone());
                menu.item(
                    PopupMenuItem::new(item.label.clone())
                        .disabled(item.disabled)
                        .on_click(move |_, _, cx| perform(&this, session, &action, cx)),
                )
            })
        }
    }
}

/// 菜单里、行尾按钮上选了一项。
fn perform(this: &WeakEntity<Sidebar>, session: u64, action: &Action, cx: &mut App) {
    let event = match action {
        Action::Copy(what, text) => return copied::copy(what, text.clone(), cx),
        Action::Do(op) => SidebarEvent::Do(op.clone()),
        Action::Merge(op) => SidebarEvent::Merge(op.clone()),
        Action::Ask(ask) => SidebarEvent::Ask(ask.clone()),
        Action::Open(path) => SidebarEvent::OpenWorktree(path.clone()),
    };
    emit(this, session, event, cx);
}

/// 菜单开着时换了仓库：那一下不能落到新仓库上。
fn emit(this: &WeakEntity<Sidebar>, session: u64, event: SidebarEvent, cx: &mut App) {
    let _ = this.update(cx, |this, cx| {
        if this.sync.session() == session {
            cx.emit(event);
        }
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    /// 复制的是什么，内容
    Copy(&'static str, String),
    Do(Op),
    Merge(Op),
    Ask(Ask),
    Open(String),
}

struct MenuItem {
    label: String,
    disabled: bool,
    action: Action,
}

/// 分区标题上的「+」：id、提示、点了问什么。
fn create(fold: Fold) -> Option<(&'static str, &'static str, Ask)> {
    match fold {
        Fold::Branches => Some(("new-branch", "从当前位置新建分支", Ask::NewBranch(None))),
        Fold::Worktrees => Some(("new-worktree", "新建 worktree", Ask::NewWorktree)),
        _ => None,
    }
}

fn menu_items(row: &Row) -> Vec<MenuItem> {
    let item = |label: &str, disabled: bool, action: Action| MenuItem {
        label: label.to_string(),
        disabled,
        action,
    };
    let name = row.label.clone();
    let checkout = |target| Action::Do(Op::Checkout(target));
    match &row.kind {
        RowKind::Branch {
            current, baseline, ..
        } => vec![
            item(
                &format!("切换到 {name}"),
                *current,
                checkout(Target::Branch(name.clone())),
            ),
            // 基线改了名或没了，SVN 那边的对照全部失效
            item("改名…", *baseline, Action::Ask(Ask::Rename(name.clone()))),
            item(
                "从这里新建分支…",
                false,
                Action::Ask(Ask::NewBranch(Some(name.clone()))),
            ),
            item(
                "删除…",
                *current || *baseline,
                Action::Ask(Ask::Delete(name.clone())),
            ),
            item("复制分支名", false, Action::Copy("分支名", name)),
        ],
        RowKind::Remote { .. } => vec![
            item(
                "检出为本地分支",
                false,
                checkout(Target::Remote(name.clone())),
            ),
            item("复制分支名", false, Action::Copy("分支名", name.clone())),
            item("删除远程分支…", false, Action::Ask(Ask::DeleteRemote(name))),
        ],
        RowKind::Tag { .. } => vec![
            item(
                &format!("切换到 {name}"),
                false,
                checkout(Target::Tag(name.clone())),
            ),
            item("推送标签", false, Action::Do(Op::PushTag(name.clone()))),
            item("复制标签名", false, Action::Copy("标签名", name)),
        ],
        RowKind::Worktree {
            path,
            current,
            main,
            ..
        } => vec![
            item("在标签页打开", *current, Action::Open(path.clone())),
            item("复制路径", false, Action::Copy("路径", path.clone())),
            // 正开着的目录搬不走
            item(
                "删除…",
                *current || *main,
                Action::Ask(Ask::DeleteWorktree {
                    name,
                    worktree: path.clone(),
                }),
            ),
        ],
        RowKind::Stash { hash, message, .. } => {
            let stash = StashRef {
                hash: hash.clone(),
                label: name,
                message: message.clone(),
            };
            vec![
                item(
                    "取回，保留这条",
                    false,
                    Action::Merge(Op::StashApply(stash.clone())),
                ),
                item(
                    "取回并删除这条",
                    false,
                    Action::Merge(Op::StashPop(stash.clone())),
                ),
                // 不确认：删完的提示条上能撤销
                item("删除（可撤销）", false, Action::Do(Op::StashDrop(stash))),
            ]
        }
        _ => Vec::new(),
    }
}

/// 行尾的按钮从右键菜单里挑最常用的两项，现在做不了的不摆出来。
fn quick<'a>(row: &Row, items: &'a [MenuItem]) -> Vec<(&'static str, IconName, &'a MenuItem)> {
    let wanted = match &row.kind {
        RowKind::Worktree { .. } => [
            ("open", IconName::SquareArrowOutUpRight, 0),
            ("delete", IconName::Trash, 2),
        ],
        RowKind::Stash { .. } => [
            ("apply", IconName::ArchiveRestore, 0),
            ("delete", IconName::Trash, 2),
        ],
        _ => return Vec::new(),
    };
    let found = wanted
        .into_iter()
        .filter_map(|(id, icon, ix)| Some((id, icon, items.get(ix)?)));
    found.filter(|(_, _, item)| !item.disabled).collect()
}

/// 双击做什么。远程分支不做：正式版也只在右键菜单里给，免得误建本地分支。
fn double_click(row: &Row) -> Option<SidebarEvent> {
    let name = || row.label.clone();
    match &row.kind {
        RowKind::Branch { current: false, .. } => {
            Some(SidebarEvent::Do(Op::Checkout(Target::Branch(name()))))
        }
        RowKind::Tag { .. } => Some(SidebarEvent::Do(Op::Checkout(Target::Tag(name())))),
        RowKind::Worktree {
            path,
            current: false,
            ..
        } => Some(SidebarEvent::OpenWorktree(path.clone())),
        _ => None,
    }
}

fn stash_index(row: &Row) -> Option<String> {
    match row.kind {
        RowKind::Stash { index, .. } => Some(format!("{{{index}}}")),
        _ => None,
    }
}

fn tooltip(row: &Row) -> String {
    let name = &row.label;
    match &row.kind {
        RowKind::Branch {
            gone,
            baseline,
            stale,
            ..
        } => {
            let mut text = format!("{name}\n单击定位 · 双击检出 · 右键更多操作");
            if *baseline {
                text.push_str("\nSVN 基线分支：记着上次与服务器对齐时的内容");
            }
            if *stale {
                text.push_str("\n落后于 SVN 基线");
            }
            if let Some(up) = gone {
                text.push('\n');
                text.push_str(&gone_upstream_tooltip(up));
            }
            text
        }
        RowKind::Remote { .. } => format!("{name}\n单击定位 · 右键检出为本地分支"),
        RowKind::Tag { .. } => format!("{name}\n单击定位 · 双击检出（游离 HEAD）· 右键更多操作"),
        RowKind::Worktree { path, .. } => {
            format!("{path}\n单击定位到它的 HEAD · 双击在标签页打开 · 右键更多操作")
        }
        RowKind::Stash { message, .. } => {
            format!("{message}\n单击查看内容 · 右键更多操作")
        }
        RowKind::Head { .. } | RowKind::Group | RowKind::Empty | RowKind::Error => name.clone(),
    }
}

/// 辅助的小字。`lit`：这一行选中着，字要亮一档才清楚。
fn small(text: impl Into<SharedString>, lit: bool) -> Div {
    div()
        .flex_none()
        .text_size(px(11.))
        .text_color(rgb(if lit { theme::MID } else { theme::META }))
        .child(text.into())
}

/// PR 编号的字色。它也画在带车道色的分支标签上，`theme.rs` 的测试逐色核对过对比度。
pub fn pr_color(variant: Variant) -> u32 {
    match variant {
        Variant::Open => theme::ADDED,
        Variant::Draft => theme::FG,
        _ => theme::MERGED,
    }
}

fn pr_badge(badge: &Badge, lit: bool) -> Div {
    small(badge.label.clone(), lit)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(pr_color(badge.variant)))
}

/// 名字右边的小标记。
fn badges(row: &Row, lit: bool) -> Vec<Div> {
    let count = |text: String| {
        let text = small(text, lit).text_color(rgb(theme::ACCENT));
        text.font_weight(FontWeight::SEMIBOLD)
    };
    let mut out = Vec::new();
    match &row.kind {
        RowKind::Branch {
            ahead,
            behind,
            gone,
            baseline,
            stale,
            ..
        } => {
            if *baseline {
                out.push(small("基线", lit));
            }
            if *stale {
                out.push(small("落后基线", lit).text_color(rgb(theme::WARN)));
            }
            if *behind > 0 {
                out.push(count(format!("↓{behind}")));
            }
            if *ahead > 0 {
                out.push(count(format!("↑{ahead}")));
            }
            if gone.is_some() {
                out.push(small("上游已删", lit));
            }
        }
        RowKind::Worktree { branch, .. } if !branch.is_empty() => {
            // 分支名可能很长，和目录名一起让出空间
            out.push(
                small(branch.clone(), lit)
                    .flex_shrink(1.)
                    .min_w(px(40.))
                    .truncate(),
            );
        }
        _ => {}
    }
    out
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.read_error.as_ref().map(|e| {
            div()
                .id("sidebar-error")
                .flex_none()
                .max_h(px(120.))
                .overflow_y_scroll()
                .px(px(8.))
                .py(px(4.))
                .text_color(rgb(theme::ERROR))
                .child(format!("读取失败，列表可能不是最新的：{e}"))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme::RAIL))
            .child(
                div().flex_none().px(px(8.)).pt(px(6.)).pb(px(4.)).child(
                    Input::new(&self.filter)
                        .small()
                        .text_size(px(12.))
                        .cleanable(true)
                        .prefix(icon(IconName::Search, 13.).text_color(rgb(theme::META))),
                ),
            )
            .children(error)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    // 滚走的那一行也等不到「移开」
                    .on_scroll(cx.listener(|this, _, _, _| this.on_button = false))
                    .child(
                        uniform_list(
                            "sidebar",
                            self.rows.len(),
                            cx.processor(|this, range: Range<usize>, _, cx| {
                                range.filter_map(|ix| this.row(ix, cx)).collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

#[cfg(test)]
#[path = "sidebar_tests.rs"]
mod tests;
