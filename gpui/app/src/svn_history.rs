//! SVN 混合仓库的历史：先用缓存画图，再联网拉新的；图底下可以往前翻页。

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::graph;
use jkk_core::engine::svn_log::{self, LogPage};
use jkk_core::vcs::RepoKind;
use jkk_view::graph::model::{GraphModel, ROW_HEIGHT};

use crate::{theme, JkkWindow, Load};

/// 一次往前翻多少个 revision，同正式版。
const PAGE: u32 = 200;

#[derive(Default)]
pub struct SvnHistory {
    /// 已经读到的历史。普通 git 仓库、还没读过时为 None
    pub page: Option<Arc<LogPage>>,
    /// 正在联网拉。丢掉它结果就不会送到，换仓库时靠这个作废
    fetching: Option<Task<()>>,
    /// 上一次没拉到：是不是在往前翻，和原因
    failed: Option<(bool, String)>,
    /// 为了哪个还不在图上的 revision 拉过了。没有读权限的永远拉不到，不能反复拉
    asked: Option<u64>,
}

/// 读一次图。混合仓库顺带给出这次用的历史。
pub struct Read {
    pub graph: Result<GraphModel, String>,
    pub page: Option<Arc<LogPage>>,
}

/// `page`：手上已有的历史；没有就读缓存。不走网络。
pub fn read(path: &str, page: Option<Arc<LogPage>>) -> Read {
    let hybrid = jkk_core::vcs::detect_repo_kind(path) == RepoKind::SvnHybrid;
    let page = hybrid.then(|| {
        page.unwrap_or_else(|| {
            // 读不到等于还没拉过：图照样画，联网那次再说原因
            let empty = LogPage {
                revs: Vec::new(),
                complete: false,
            };
            Arc::new(svn_log::read_log(path).unwrap_or(empty))
        })
    });
    let graph = graph::load(path)
        .map(|data| match &page {
            Some(page) => GraphModel::build_hybrid(data, &page.revs),
            None => GraphModel::build(data),
        })
        .map_err(|e| e.message);
    Read { graph, page }
}

impl JkkWindow {
    /// 图读回来之后调用。`page` 是那次用的历史。
    pub fn svn_history_read(&mut self, page: Option<Arc<LogPage>>, cx: &mut Context<Self>) {
        let first = self.svn.page.is_none() && page.is_some();
        if first {
            // 读图期间可能已经拉到更新的，那时不盖回去
            self.svn.page = page;
        }
        if first {
            self.fetch_svn(false, cx);
        } else {
            self.fetch_missing(cx);
        }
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
                        let same = this.svn.page.as_ref().is_some_and(|p| p.revs == page.revs);
                        this.svn.page = Some(Arc::new(page));
                        match &this.nudge {
                            Some(nudge) if !same => nudge.changed(),
                            _ => this.fetch_missing(cx),
                        }
                    }
                    Err(e) => this.svn.failed = Some((older, e.message)),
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
