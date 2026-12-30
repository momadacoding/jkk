//! 合并、rebase 等停在半路时，右边顶部的横幅：还剩几个冲突、继续、放弃。

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use jkk_core::engine::operation::abort_plan;
use jkk_view::changes::operation::{banner, describe_abort};

use crate::icons::icon;
use crate::ops::Op;
use crate::pages::Page;
use crate::{theme, JkkWindow, Notice};

impl JkkWindow {
    pub fn operation_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let local = self.local.read(cx);
        // SVN 的更新、手动跟进停在 rebase 上：从 SVN 的横幅收尾，这里的「放弃」会拆散它
        if self.svn_state.unfinished() {
            return None;
        }
        let (state, conflicts) = local.operation()?;
        let b = banner(state, conflicts)?;
        let busy = self.checking || local.busy();
        let button = |id: &'static str, label: String, off: bool, tip: String| {
            let tip = SharedString::from(tip);
            let d = div()
                .id(id)
                .flex_none()
                .px(px(10.))
                .py(px(3.))
                .rounded(px(6.))
                // 横幅是黄底，光靠底色看不出是按钮
                .border_1()
                .border_color(rgb(theme::WARN_BORDER))
                .child(label)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
            if off {
                d.text_color(rgb(theme::META))
            } else {
                d.bg(rgb(theme::RAISED))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
            }
        };
        let go_off = busy || b.continue_blocked.is_some();
        let go = button(
            "operation-continue",
            b.continue_label,
            go_off,
            b.continue_blocked.unwrap_or(b.continue_tip),
        );
        let go = if go_off {
            go
        } else {
            let more = b.replays_more;
            go.bg(rgb(theme::ACCENT))
                .border_color(rgb(theme::ACCENT))
                .text_color(rgb(theme::ON_ACCENT))
                .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let op = Op::Continue(state);
                    if more {
                        this.start_merge(op, window, cx);
                    } else {
                        this.start(op, cx);
                    }
                }))
        };
        let stop = button(
            "operation-abort",
            b.abort_label,
            busy,
            "回到开始之前，会先问一次".to_string(),
        );
        let stop = if busy {
            stop
        } else {
            stop.text_color(rgb(theme::ERROR))
                .on_click(cx.listener(move |this, _, window, cx| this.ask_abort(state, window, cx)))
        };
        let text = div()
            .id("operation-text")
            .flex_1()
            .min_w_0()
            .truncate()
            .child(b.text);
        let text = if conflicts > 0 {
            text.cursor_pointer()
                .hover(|s| s.text_color(rgb(theme::FG)))
                .tooltip(|window, cx| {
                    Tooltip::new("打开本地改动，选中第一个冲突文件").build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.go_to(Page::Changes, cx);
                    this.local
                        .update(cx, |local, cx| local.open_first_conflict(cx));
                }))
        } else {
            text
        };
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .px_3()
                .py(px(5.))
                .bg(rgb(theme::WARN_BG))
                .text_color(rgb(theme::FG))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(icon(IconName::TriangleAlert, 15.).text_color(rgb(theme::WARN)))
                .child(text)
                .child(go)
                .child(stop),
        )
    }

    /// 先让引擎算出会丢什么，再问。
    fn ask_abort(&mut self, state: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        if self.checking {
            return;
        }
        self.checking = true;
        cx.notify();
        let opened = self.opened;
        let work = cx
            .background_executor()
            .spawn(async move { abort_plan(&path, state) });
        cx.spawn_in(window, async move |this, cx| {
            let plan = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.opened != opened {
                    return;
                }
                this.checking = false;
                cx.notify();
                match plan {
                    // 等的时候开了别的框：不盖上去
                    Ok(_) if !this.may_ask("放弃", window, cx) => {}
                    Ok(plan) => {
                        let open = this.local.read(cx).open_in_tools();
                        if let Some(confirm) = describe_abort(&plan, &open) {
                            this.ask_first(confirm, Op::Abort(plan), window, cx);
                        }
                    }
                    Err(e) => {
                        let why = crate::ops::explain_svn(e).message;
                        this.notice = Some(Notice::error(format!("没有放弃：{why}")));
                    }
                }
            });
        })
        .detach();
    }

    /// 停下的操作收尾了：说「停在半路」的那条提示跟着收起，不然会一直挂着。
    pub fn drop_halfway_notice(&mut self, cx: &mut Context<Self>) {
        let halfway = self
            .local
            .read(cx)
            .operation()
            .is_some_and(|(state, _)| state != "normal");
        let finished = std::mem::replace(&mut self.was_halfway, halfway) && !halfway;
        if finished && self.notice.as_ref().is_some_and(|n| n.halfway) {
            self.notice = None;
        }
    }
}
