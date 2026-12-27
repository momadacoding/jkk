//! 右侧显示哪一页：提交图，或工作区的改动。入口在侧边栏顶部，同正式版的 `SidebarNav`。

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{theme, JkkWindow};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Commits,
    Changes,
}

impl JkkWindow {
    pub fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.local
            .update(cx, |local, cx| local.set_visible(page == Page::Changes, cx));
        cx.notify();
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
            Some(n) if n > 0 => format!("Local Changes ({n})"),
            _ => "Local Changes".to_string(),
        };
        let item = |id: &'static str, page: Page, label: String| {
            div()
                .id(id)
                .flex()
                .items_center()
                .px(px(8.))
                .py(px(4.))
                .cursor_pointer()
                .map(|d| {
                    if self.page == page {
                        d.bg(rgb(0x37414d)).text_color(rgb(0xffffff))
                    } else {
                        d.hover(|s| s.bg(rgb(0x2a2a2a)))
                    }
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.go_to(page, cx)))
        };
        div()
            .flex_none()
            .py(px(3.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(item("nav-changes", Page::Changes, changes))
            .child(item(
                "nav-commits",
                Page::Commits,
                "All Commits".to_string(),
            ))
    }
}
