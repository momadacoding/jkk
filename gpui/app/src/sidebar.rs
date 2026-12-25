//! 侧边栏：分支、tag、worktree、stash。对应 Tauri 版 `BranchView`、`TagView`、`WorktreeView`、`StashView`。
//!
//! refs 用读图时那一份，其余的自己读。这里只管显示和点了什么，动作交给主窗口。

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::stash::{self, StashEntry};
use jkk_core::engine::{repo, svn_follow, worktree};
use jkk_core::vcs::{self, RepoKind};
use jkk_view::changes::sync::{Landed, Sync};
use jkk_view::graph::model::GraphModel;
use jkk_view::graph::ref_pills::gone_upstream_tooltip;
use jkk_view::sidebar::rows::{self, is_open, lit_keys, Fold, Folds, Info, Row, RowKind};

use crate::checkout::Target;
use crate::theme;

const LINE: f32 = 24.;

pub enum SidebarEvent {
    /// 单击：在图上定位，或看 stash 的内容。不动仓库
    Select(Rc<Row>),
    Checkout(Target),
    /// 在这个窗口打开那个 worktree
    OpenWorktree(String),
}

pub struct Sidebar {
    /// 当前仓库，以及读取的先后。这里从不写
    sync: Sync,
    info: Option<Info>,
    read_error: Option<String>,
    graph: Option<Rc<GraphModel>>,
    /// 用户点过的收起与展开。换仓库也留着
    folds: Folds,
    rows: Vec<Rc<Row>>,
    /// 亮着的行
    lit: Vec<String>,
    /// 上一次单击的行。两次点击之间列表可能刷新过，双击要确认点的是同一行
    last_click: Option<String>,
    scroll: UniformListScrollHandle,
    /// 开着的右键菜单。这时不出悬停提示，否则会盖在菜单上
    menu: Option<(WeakEntity<PopupMenu>, Subscription)>,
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
        capabilities,
    })
}

impl Sidebar {
    pub fn new() -> Self {
        Sidebar {
            sync: Sync::default(),
            info: None,
            read_error: None,
            graph: None,
            folds: Folds::new(),
            rows: Vec::new(),
            lit: Vec::new(),
            last_click: None,
            scroll: UniformListScrollHandle::new(),
            menu: None,
        }
    }

    pub fn set_repo(&mut self, repo: Option<String>, cx: &mut Context<Self>) {
        self.sync.open(repo);
        self.info = None;
        self.read_error = None;
        self.graph = None;
        self.lit.clear();
        self.last_click = None;
        self.scroll = UniformListScrollHandle::new();
        self.rebuild(cx);
        self.refresh(cx);
    }

    /// 图读回来了：分支和 tag 用它的。
    pub fn set_graph(&mut self, graph: Rc<GraphModel>, cx: &mut Context<Self>) {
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
        cx.notify();
        self.rows = match (&self.info, &self.graph, self.sync.repo()) {
            (Some(info), Some(g), Some(repo)) => {
                rows::build(info, &g.refs, &g.commits, repo, &self.folds)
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
        self.rebuild(cx);
    }

    fn row_clicked(&mut self, row: &Rc<Row>, event: &ClickEvent, cx: &mut Context<Self>) {
        if let RowKind::Head { fold, .. } = row.kind {
            self.last_click = None;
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
            .h(px(LINE))
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .pr(px(16.));
        let base = match &row.kind {
            RowKind::Empty => {
                let text = div().text_color(rgb(theme::META)).child(row.label.clone());
                return Some(base.pl(px(26.)).child(text).into_any_element());
            }
            RowKind::Error => {
                let text = row.label.clone();
                let el = base
                    .pl(px(26.))
                    .text_color(rgb(theme::ERROR))
                    .child(div().min_w_0().truncate().child(text.clone()))
                    .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx));
                return Some(el.into_any_element());
            }
            _ => base.cursor_pointer().on_click(cx.listener({
                let row = row.clone();
                move |this, event, _, cx| this.row_clicked(&row, event, cx)
            })),
        };
        let name = div().min_w_0().truncate().child(row.label.clone());
        if let RowKind::Head { fold, count, open } = row.kind {
            let group = matches!(fold, Fold::Local | Fold::Remote);
            let count = count.map(|n| n.to_string());
            return Some(
                base.pl(px(if group { 14. } else { 6. }))
                    .when(!group, |d| {
                        d.bg(rgb(theme::TOOLBAR_BG))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .hover(|s| s.bg(rgb(0x2a2d2e)))
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .text_size(px(9.))
                            .text_color(rgb(theme::META))
                            .child(if open { "▼" } else { "▶" }),
                    )
                    .child(name)
                    .children(count.map(small))
                    .into_any_element(),
            );
        }
        let lit = self.lit.contains(&row.key);
        let current = matches!(
            row.kind,
            RowKind::Branch { current: true, .. } | RowKind::Worktree { current: true, .. }
        );
        let grouped = matches!(row.kind, RowKind::Branch { .. } | RowKind::Remote { .. });
        let tip = SharedString::from(tooltip(&row));
        let el = base
            .pl(px(if grouped { 22. } else { 14. }))
            .map(|d| {
                if lit {
                    d.bg(rgb(0x37414d))
                } else {
                    d.hover(|s| s.bg(rgb(0x2a2a2a)))
                }
            })
            .child(
                div()
                    .flex_none()
                    .w(px(8.))
                    .text_size(px(8.))
                    .text_color(rgb(0x81c784))
                    .when(current, |d| d.child("●")),
            )
            .when_some(stash_index(&row), |d, ix| d.child(small(ix)))
            .child(name.when(current, |d| {
                d.font_weight(FontWeight::BOLD).text_color(rgb(0xffffff))
            }))
            .children(badges(&row))
            .when(!self.menu_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            });
        let items = menu_items(&row);
        if items.is_empty() {
            return Some(el.into_any_element());
        }
        let menu = self.menu(items, cx);
        Some(el.context_menu(menu).into_any_element())
    }

    /// 那一行刷新没了时菜单跟着消失，不会通知，所以还要看它在不在。
    fn menu_open(&self) -> bool {
        self.menu
            .as_ref()
            .is_some_and(|(m, _)| m.upgrade().is_some())
    }

    fn menu_opened(&mut self, menu: &Entity<PopupMenu>, cx: &mut Context<Self>) {
        let closed = cx.subscribe(menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu.downgrade(), closed));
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
                        .on_click(move |_, _, cx| match &action {
                            Action::Copy(text) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            }
                            Action::Checkout(target) => {
                                emit(&this, session, SidebarEvent::Checkout(target.clone()), cx);
                            }
                            Action::Open(path) => {
                                emit(&this, session, SidebarEvent::OpenWorktree(path.clone()), cx);
                            }
                        }),
                )
            })
        }
    }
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
    Copy(String),
    Checkout(Target),
    Open(String),
}

struct MenuItem {
    label: String,
    disabled: bool,
    action: Action,
}

fn menu_items(row: &Row) -> Vec<MenuItem> {
    let item = |label: &str, disabled: bool, action: Action| MenuItem {
        label: label.to_string(),
        disabled,
        action,
    };
    let name = row.label.clone();
    match &row.kind {
        RowKind::Branch { current, .. } => vec![
            item(
                &format!("Checkout {name}"),
                *current,
                Action::Checkout(Target::Branch(name.clone())),
            ),
            item("Copy branch name", false, Action::Copy(name)),
        ],
        RowKind::Remote { .. } => vec![
            item(
                "Checkout as local branch",
                false,
                Action::Checkout(Target::Remote(name.clone())),
            ),
            item("Copy branch name", false, Action::Copy(name)),
        ],
        RowKind::Tag { .. } => vec![
            item(
                &format!("Checkout {name}"),
                false,
                Action::Checkout(Target::Tag(name.clone())),
            ),
            item("Copy tag name", false, Action::Copy(name)),
        ],
        RowKind::Worktree { path, current, .. } => vec![
            item("Open in this window", *current, Action::Open(path.clone())),
            item("Copy path", false, Action::Copy(path.clone())),
        ],
        _ => Vec::new(),
    }
}

/// 双击做什么。远程分支不做：正式版也只在右键菜单里给，免得误建本地分支。
fn double_click(row: &Row) -> Option<SidebarEvent> {
    let name = || row.label.clone();
    match &row.kind {
        RowKind::Branch { current: false, .. } => {
            Some(SidebarEvent::Checkout(Target::Branch(name())))
        }
        RowKind::Tag { .. } => Some(SidebarEvent::Checkout(Target::Tag(name()))),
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
            format!("{path}\n单击定位到它的 HEAD · 双击在这个窗口打开 · 右键更多操作")
        }
        RowKind::Stash { message, .. } => format!("{message}\n单击查看内容"),
        RowKind::Head { .. } | RowKind::Empty | RowKind::Error => name.clone(),
    }
}

fn small(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(px(10.))
        .text_color(rgb(theme::META))
        .child(text.into())
}

/// 名字右边的小标记。
fn badges(row: &Row) -> Vec<Div> {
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
                out.push(small("基线"));
            }
            if *stale {
                out.push(small("落后基线").text_color(rgb(theme::WORKDIR)));
            }
            if *behind > 0 {
                out.push(small(format!("↓ {behind}")));
            }
            if *ahead > 0 {
                out.push(small(format!("↑ {ahead}")));
            }
            if gone.is_some() {
                out.push(small("gone").italic());
            }
        }
        RowKind::Worktree { branch, .. } if !branch.is_empty() => {
            // 分支名可能很长，和目录名一起让出空间
            out.push(
                small(branch.clone())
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
            .bg(rgb(theme::BG))
            .children(error)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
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
