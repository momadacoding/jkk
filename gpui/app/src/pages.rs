//! 右侧显示哪一页：提交图，或工作区的改动。入口在侧边栏顶部，同正式版的 `SidebarNav`。

use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_view::history::{Tab, Target};

use crate::file_history::{FileHistory, HistoryEvent};
use crate::icons::icon;
use crate::{theme, JkkWindow, Notice};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Commits,
    Changes,
    /// 一个文件的历史与 Blame，看的是 `JkkWindow::history`
    File,
}

impl JkkWindow {
    pub fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        if page != Page::File {
            self.history = None;
        }
        self.sync_local(cx);
        cx.notify();
    }

    /// 本地改动看得见没有：要在这一页，标签页也要正显示着。
    pub fn sync_local(&mut self, cx: &mut Context<Self>) {
        let visible = self.shown && self.page == Page::Changes;
        self.local
            .update(cx, |local, cx| local.set_visible(visible, cx));
    }

    /// 打开一个文件的历史或 Blame。
    pub fn open_history(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        if self.page != Page::File {
            self.history_from = self.page;
        }
        self.follow = None;
        let (tz, prefs) = (self.tz.clone(), self.prefs.clone());
        let split = self.history_split.clone();
        let view = cx.new(|cx| FileHistory::new(repo, target, tz, prefs, split, cx));
        cx.subscribe(&view, |this, _, event, cx| match event {
            HistoryEvent::Close => this.go_to(this.history_from, cx),
            HistoryEvent::Reveal(id) => this.reveal_or_say(id, "这个提交", cx),
            HistoryEvent::RevealRevision { rev, baseline } => {
                if this.reveal(&format!("svn:{rev}"), cx) {
                    return;
                }
                this.reveal_or_say(baseline, &format!("r{rev} 和收着它的基线"), cx);
            }
        })
        .detach();
        self.history = Some(view);
        self.show_page(Page::File, cx);
    }

    /// 从命令窗口选了一个文件。
    pub fn open_file(&mut self, tab: Tab, path: &str, cx: &mut Context<Self>) {
        self.drop_passing_notice(cx);
        match self.local.read(cx).history_of(path) {
            Ok(target) => self.open_history(target.on(tab), cx),
            Err(why) => {
                self.notice = Some(Notice::passing(format!("{path}：{why}")));
                cx.notify();
            }
        }
    }

    /// 用户点着换页。
    pub fn go_to(&mut self, page: Page, cx: &mut Context<Self>) {
        self.drop_passing_notice(cx);
        if self.page != page {
            // 检出后还在等新提交出现的话，不能过一会儿又把人拽回提交图
            self.follow = None;
        }
        self.show_page(page, cx);
    }

    pub fn nav(&self, cx: &mut Context<Self>) -> Div {
        let changes = match self.local.read(cx).count() {
            Some(n) if n > 0 => Some(n.to_string()),
            _ => None,
        };
        let item =
            |id: &'static str, page: Page, name, label: &'static str, count: Option<String>| {
                let on = self.page == page;
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_color(rgb(theme::MID))
                    .map(|d| {
                        if on {
                            d.bg(rgba(theme::SELECTED_BG))
                                .text_color(rgb(theme::FG))
                                .font_weight(FontWeight::SEMIBOLD)
                        } else {
                            d.hover(|s| s.bg(rgba(theme::HOVER_BG)))
                        }
                    })
                    .child(icon(name, 15.).when(on, |i| i.text_color(rgb(theme::ACCENT))))
                    .child(label)
                    .children(count.map(|n| div().ml_auto().text_size(px(11.)).child(n)))
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to(page, cx)))
            };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(8.))
            .pt(px(8.))
            .pb(px(2.))
            .bg(rgb(theme::RAIL))
            .child(item(
                "nav-commits",
                Page::Commits,
                IconName::GitCommitHorizontal,
                "提交历史",
                None,
            ))
            .child(item(
                "nav-changes",
                Page::Changes,
                IconName::SquarePen,
                "本地改动",
                changes,
            ))
    }
}
