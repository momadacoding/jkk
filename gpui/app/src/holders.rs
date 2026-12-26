//! 删 worktree 时目录被占着：列出占着它的进程，逐个给「结束进程」。对应 Tauri 版 `WorktreeHoldersPanel`。

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::process_holders::Holder;
use jkk_core::engine::worktree_ops;
use jkk_view::worktree::holders::{reason, why_not_killable};

use crate::theme;

/// 「确认结束」等多久没点就复原。走开一阵回来，一下点击不该直接结束进程。
const ARM_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Holders {
    path: String,
    worktree: String,
    /// None 是还在查
    list: Option<Vec<Holder>>,
    load_error: Option<String>,
    end_error: Option<String>,
    /// 点过一下、等着再点一下的那个，和它是第几次
    armed: Option<(u32, u64)>,
    arm_seq: u64,
    ending: Option<u32>,
    ended_any: bool,
    /// 正在重试删除，这时不去结束进程
    pub locked: bool,
}

impl Holders {
    pub fn new(path: String, worktree: String, cx: &mut Context<Self>) -> Self {
        let mut this = Holders {
            path,
            worktree,
            list: None,
            load_error: None,
            end_error: None,
            armed: None,
            arm_seq: 0,
            ending: None,
            ended_any: false,
            locked: false,
        };
        this.load(cx);
        this
    }

    /// 正在结束某个进程：这时点删除会和它抢。
    pub fn ending(&self) -> bool {
        self.ending.is_some()
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let (path, worktree) = (self.path.clone(), self.worktree.clone());
        let work = cx
            .background_executor()
            .spawn(async move { worktree_ops::worktree_holders(&path, &worktree) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.ending = None;
                match result {
                    Ok(list) => {
                        this.list = Some(list);
                        this.load_error = None;
                    }
                    Err(e) => {
                        this.list.get_or_insert_default();
                        this.load_error = Some(e.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 点两下才结束：那个进程里没保存的东西会丢。连着的双击只算第一下。
    fn end(&mut self, holder: &Holder, clicks: usize, cx: &mut Context<Self>) {
        if self.locked || self.ending() {
            return;
        }
        cx.notify();
        if self.armed.is_none_or(|(pid, _)| pid != holder.pid) {
            self.arm_seq += 1;
            let armed = Some((holder.pid, self.arm_seq));
            self.armed = armed;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ARM_TIMEOUT).await;
                let _ = this.update(cx, |this, cx| {
                    if this.armed == armed {
                        this.armed = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        if clicks > 1 {
            return;
        }
        self.armed = None;
        self.ending = Some(holder.pid);
        self.end_error = None;
        let (path, worktree) = (self.path.clone(), self.worktree.clone());
        let (pid, held) = (holder.pid, holder.path.clone());
        let work = cx.background_executor().spawn(async move {
            worktree_ops::terminate_worktree_holder(&path, &worktree, pid, Some(&held))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.ended_any = true,
                    Err(e) => this.end_error = Some(e.message),
                }
                // 失败也重查：多半是它自己已经没了。查回来之前仍算在结束中
                this.load(cx);
            });
        })
        .detach();
    }

    fn row(&self, holder: &Holder, cx: &mut Context<Self>) -> Div {
        let armed = self.armed.is_some_and(|(pid, _)| pid == holder.pid);
        let small = |text: String| div().text_color(rgb(theme::META)).child(text);
        let why_not = why_not_killable(holder);
        let button = why_not.is_none().then(|| {
            let holder = holder.clone();
            Button::new(("end-holder", holder.pid as usize))
                .label(if self.ending == Some(holder.pid) {
                    "正在结束…"
                } else if armed {
                    "确认结束"
                } else {
                    "结束进程"
                })
                .when(armed, |b| b.danger())
                .disabled(self.locked || self.ending())
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.end(&holder, event.click_count(), cx);
                }))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(format!("{}  PID {}", holder.name, holder.pid))
                    .child(small(match why_not {
                        Some(why) => format!("{}（{why}）", reason(holder, &self.worktree)),
                        None => reason(holder, &self.worktree),
                    }))
                    // 只是旁证的那一类，把命令行摆出来才好判断
                    .children(holder.command_line.clone().map(small)),
            )
            .children(button.map(|b| div().flex_none().child(b)))
    }
}

impl Render for Holders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = |text: &str| div().text_color(rgb(theme::META)).child(text.to_string());
        let error = |text: String| div().text_color(rgb(theme::ERROR)).child(text);
        let mut body = div().flex().flex_col().gap(px(6.));
        match &self.list {
            None => return body.child(note("正在查是哪些进程占着它…")),
            Some(list) if !list.is_empty() => {
                let rows = list.iter().map(|h| self.row(h, cx)).collect::<Vec<_>>();
                body = body.child("占着这个 worktree 的进程：").child(
                    div()
                        .id("holders")
                        .max_h(px(200.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(rows),
                );
            }
            Some(_) if self.load_error.is_none() => {
                body = body.child(note(if self.ended_any {
                    "占着它的进程都结束了，再点一次删除试试。"
                } else {
                    "没查到占着它的进程。可能刚刚退出了，再点一次删除试试；还不行，多半是以管理员身份运行的程序，请到任务管理器里找。"
                }));
            }
            Some(_) => {}
        }
        body.children(self.end_error.clone().map(error)).children(
            self.load_error
                .as_ref()
                .map(|e| error(format!("查占用进程失败：{e}"))),
        )
    }
}
