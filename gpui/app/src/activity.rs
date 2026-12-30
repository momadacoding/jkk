//! 最近操作：做过什么、成没成。提示条关掉、错过之后，在状态栏右边找得回来。只记这次打开以来的。

use std::collections::VecDeque;

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::{tz::TimeZone, Timestamp};

use crate::icons::icon;
use crate::{theme, JkkWindow};

/// 记多少条，再多就丢最早的
const KEEP: usize = 50;

struct Entry {
    at: Timestamp,
    /// 仓库的目录名：操作做完时可能已经换到别的仓库
    repo: String,
    what: String,
    /// 没做成的原因
    failed: Option<String>,
}

#[derive(Default)]
pub struct Activity {
    /// 新的在前
    entries: VecDeque<Entry>,
    open: bool,
    scroll: ScrollHandle,
}

impl Activity {
    pub fn add(&mut self, path: &str, what: String, failed: Option<&str>) {
        let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']);
        self.entries.push_front(Entry {
            at: Timestamp::now(),
            repo: name.into_iter().next().unwrap_or(path).to_string(),
            what,
            failed: failed.map(|e| e.trim().to_string()),
        });
        self.entries.truncate(KEEP);
    }

    #[cfg(test)]
    pub fn last_failed(&self) -> bool {
        self.entries.front().is_some_and(|e| e.failed.is_some())
    }
}

impl JkkWindow {
    /// 状态栏右边的入口。
    pub fn activity_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = match self.activity.entries.len() {
            0 => "最近操作".to_string(),
            n => format!("最近操作 {n}"),
        };
        div()
            .id("activity")
            .ml_auto()
            .flex_none()
            .px(px(6.))
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(theme::HOVER_BG)).text_color(rgb(theme::FG)))
            .child(label)
            // 按下时外面那层会先收起它，这里不拦的话松开时又打开
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.activity.open = !this.activity.open;
                cx.notify();
            }))
    }

    pub fn activity_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.activity.open {
            return None;
        }
        let entries = self.activity.entries.iter();
        let list = entries.map(|e| activity_row(e, &self.tz));
        let empty = self.activity.entries.is_empty();
        let panel = div()
            .id("activity-panel")
            .occlude()
            .absolute()
            .right(px(10.))
            .bottom(px(32.))
            .w(px(420.))
            .max_h(px(360.))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .bg(rgb(theme::RAISED))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.activity.open = false;
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("最近操作"),
            )
            .child(
                div()
                    .id("activity-list")
                    .min_h_0()
                    .track_scroll(&self.activity.scroll)
                    .overflow_y_scroll()
                    .pb(px(8.))
                    .when(empty, |d| {
                        let text = div().px(px(14.)).text_color(rgb(theme::META));
                        d.child(text.child("这次打开以来还没有做过操作"))
                    })
                    .children(list),
            )
            .vertical_scrollbar(&self.activity.scroll);
        Some(panel.into_any_element())
    }
}

fn activity_row(entry: &Entry, tz: &TimeZone) -> Div {
    let time = entry
        .at
        .to_zoned_datetime(tz.clone())
        .strftime("%H:%M")
        .to_string();
    let (mark, color) = if entry.failed.is_some() {
        (IconName::TriangleAlert, theme::ERROR)
    } else {
        (IconName::Check, theme::ADDED)
    };
    div()
        .flex()
        .items_start()
        .gap(px(9.))
        .px(px(14.))
        .py(px(5.))
        .child(
            div()
                .flex_none()
                .pt(px(2.))
                .child(icon(mark, 13.).text_color(rgb(color))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().child(entry.what.clone()))
                .children(entry.failed.clone().map(|why| {
                    div()
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(rgb(theme::MID))
                        .child(why)
                })),
        )
        .child(
            div()
                .flex_none()
                .max_w(px(150.))
                .truncate()
                .text_size(px(11.))
                .text_color(rgb(theme::META))
                .child(format!("{} {time}", entry.repo)),
        )
}
