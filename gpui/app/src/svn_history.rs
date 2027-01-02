//! SVN 混合仓库的历史：先用缓存画图，再联网拉新的；图底下可以往前翻页。

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::graph;
use jkk_core::engine::svn_basemap::read_base_map;
use jkk_core::engine::svn_log::{self, LogPage};
use jkk_core::vcs::RepoKind;
use jkk_view::changes::commit::{FOREIGN_GIT, HALF_SET_UP};
use jkk_view::graph::model::{GraphModel, ROW_HEIGHT};

use crate::{theme, JkkWindow, Load};

/// 一次往前翻多少个 revision，同正式版。
const PAGE: u32 = 200;

#[derive(Default)]
pub struct SvnHistory {
    /// 已经读到的历史。普通 git 仓库、还没读到时为 None
    pub page: Option<Arc<LogPage>>,
    /// 打开后那一次联网拉过了
    started: bool,
    /// 正在联网拉。丢掉它结果就不会送到，换仓库时靠这个作废
    fetching: Option<Task<()>>,
    /// 拉的途中自己又提交了一版：拉完再拉一次
    pending: bool,
    /// 上一次没拉到：是不是在往前翻，和原因
    failed: Option<(bool, String)>,
    /// 为了哪个还不在图上的 revision 拉过了。没有读权限的永远拉不到，不能反复拉
    asked: Option<u64>,
}

/// 读一次图。混合仓库顺带给出这次用的历史。
pub struct Read {
    pub graph: Result<GraphModel, String>,
    pub page: Option<Arc<LogPage>>,
    hybrid: bool,
    /// SVN 工作副本，还没有初始化
    raw: bool,
}

/// `page`：手上已有的历史；没有就读缓存。不走网络。
pub fn read(path: &str, page: Option<Arc<LogPage>>) -> Read {
    let kind = jkk_core::vcs::detect_repo_kind(path);
    let not_ready = |why: &str| Read {
        graph: Err(why.to_string()),
        page: None,
        hybrid: false,
        raw: kind == RepoKind::SvnUninitialized,
    };
    match kind {
        RepoKind::SvnSuspicious => return not_ready(FOREIGN_GIT),
        RepoKind::SvnUninitialized => return not_ready("这里没有 .git"),
        RepoKind::Git | RepoKind::SvnHybrid => {}
    }
    let hybrid = kind == RepoKind::SvnHybrid;
    // 读不到（比如工作副本正被别的 SVN 客户端占着）就先不带 SVN 历史画图，下次读图再试
    let cached = || svn_log::read_log(path).ok().map(Arc::new);
    let page = if hybrid { page.or_else(cached) } else { None };
    let top = |id: &str| {
        let map = read_base_map(path, id).ok()?;
        map.revs.into_values().chain(map.gone.into_values()).max()
    };
    let data = graph::load(path);
    if hybrid && data.as_ref().is_ok_and(|d| d.commits.is_empty()) {
        return not_ready(HALF_SET_UP);
    }
    let graph = data
        .map(|data| match &page {
            Some(page) => GraphModel::build_hybrid(data, page, &top),
            None if hybrid => {
                let revs = Vec::new();
                let complete = false;
                GraphModel::build_hybrid(data, &LogPage { revs, complete }, &top)
            }
            None => GraphModel::build(data),
        })
        .map_err(|e| e.message);
    Read {
        graph,
        page,
        hybrid,
        raw: false,
    }
}

impl JkkWindow {
    /// 用读回来的一份：换上图，记下历史，该联网时联网。
    pub fn took_reading(&mut self, read: Read, window: &mut Window, cx: &mut Context<Self>) {
        // 正看着图时 .git 没了，图先留着，照读不到说
        if read.raw && !matches!(self.load, Load::Loaded(_)) {
            self.show_setup(window, cx);
            return;
        }
        self.show_graph(read.graph, cx);
        if self.svn.page.is_none() {
            // 读图期间可能已经拉到更新的，那时不盖回去
            self.svn.page = read.page;
        }
        if read.hybrid && !self.svn.started {
            self.svn.started = true;
            self.fetch_svn(false, cx);
            self.check_pinned(cx);
        } else {
            self.fetch_missing(cx);
        }
        self.svn_changed(read.hybrid, cx);
        self.check_drivers(cx);
    }

    /// 基线走到了还没拉过的 revision（在别处更新或交付过）：拉一次。
    fn fetch_missing(&mut self, cx: &mut Context<Self>) {
        let Load::Loaded(model) = &self.load else {
            return;
        };
        let missing = model.svn_missing;
        if missing.is_some() && missing != self.svn.asked && self.svn.fetching.is_none() {
            self.svn.asked = missing;
            self.fetch_svn(false, cx);
        }
    }

    /// 自己刚提交了一版。`fetch_missing` 认不出它：基线提交还停在旧的 revision，只是另有几个文件更新。
    pub fn fetch_own_commit(&mut self, cx: &mut Context<Self>) {
        if self.svn.fetching.is_some() {
            self.svn.pending = true;
        } else {
            self.fetch_svn(false, cx);
        }
    }

    /// `older`：往前翻一页；否则拉新的。
    fn fetch_svn(&mut self, older: bool, cx: &mut Context<Self>) {
        let (Some(repo), None) = (self.repo_path(), &self.svn.fetching) else {
            return;
        };
        self.svn.failed = None;
        let work = cx
            .background_executor()
            .spawn(async move { svn_log::fetch_log(&repo, older, PAGE) });
        self.svn.fetching = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.svn.fetching = None;
                match result {
                    Ok(page) => {
                        let same = this.svn.page.as_ref().is_some_and(|p| **p == page);
                        this.svn.page = Some(Arc::new(page));
                        match &this.nudge {
                            Some(nudge) if !same => nudge.changed(),
                            _ => this.fetch_missing(cx),
                        }
                    }
                    Err(e) => {
                        this.svn.failed = Some((older, e.message));
                        // 缓存也没读到：再试一次，不然断网时一条 SVN 历史都没有
                        if let (None, Some(nudge)) = (&this.svn.page, &this.nudge) {
                            nudge.changed();
                        }
                    }
                }
                if std::mem::take(&mut this.svn.pending) {
                    this.fetch_svn(false, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 图的最后一行：往前翻页，或者说清为什么没有更早的。
    pub fn svn_footer(&self, indent: f32, cx: &mut Context<Self>) -> AnyElement {
        let complete = self.svn.page.as_ref().is_some_and(|p| p.complete);
        let (text, older) = if self.svn.fetching.is_some() {
            ("正在拉取 SVN 历史…".to_string(), None)
        } else if let Some((older, why)) = &self.svn.failed {
            let why = why.lines().next().unwrap_or_default();
            (format!("SVN 历史没拉到，点一下重试：{why}"), Some(*older))
        } else if complete {
            ("SVN 历史到头了，没有更早的".to_string(), None)
        } else {
            ("加载更早的 SVN 历史".to_string(), Some(true))
        };
        let full = self.svn.failed.as_ref().map(|(_, why)| why.clone());
        div()
            .id("svn-older")
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .pl(px(indent))
            .pr(px(8.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(match older {
                        Some(_) => theme::ACCENT,
                        None => theme::META,
                    }))
                    .child(text),
            )
            .when_some(full, |d, full| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                })
            })
            .when_some(older, |d, older| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgba(theme::HOVER_BG)))
                    .on_click(cx.listener(move |this, _, _, cx| this.fetch_svn(older, cx)))
            })
            .test_support()
            .into_any_element()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::read;
    use crate::test_repo::Repo;

    /// 工作副本被别的 SVN 客户端占着时读不到。记成「空的」，之后每次刷新都不会再去读。
    #[test]
    fn history_that_could_not_be_read_is_not_taken_for_empty() {
        let repo = Repo::new("svn-unreadable");
        repo.write("a.txt", b"a\n");
        repo.commit();
        std::fs::create_dir(repo.0.join(".svn")).unwrap();
        repo.write(".git/mygitclient.json", b"{}");
        let read = read(repo.path(), None);
        assert!(read.graph.unwrap().is_hybrid());
        assert!(read.page.is_none());
    }
}
