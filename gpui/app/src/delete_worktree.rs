//! 删除 worktree 的框。对应 Tauri 版 `DeleteWorktreeDialog`。
//!
//! 有没有没提交的改动不预先查：先按不强制删一次，引擎说有再把按钮换成「仍要删除」，
//! 判断和执行是同一段代码。

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::worktree_ops::{
    self, DeletedWorktree, WorktreeDeleteInfo, STRIP_THRESHOLD, TRASH_KEEP,
};
use jkk_core::error::GitError;

use crate::changes::Nudge;
use crate::holders::Holders;
use crate::local_changes::LocalChanges;
use crate::theme;

const CHANGED: &str = "delete_changed";

/// 在后台线程调用。和框里写的不一样就什么都不做。
pub(crate) fn run(
    path: &str,
    worktree: &str,
    shown: &WorktreeDeleteInfo,
    force: bool,
) -> Result<DeletedWorktree, GitError> {
    if worktree_ops::worktree_delete_info(path, worktree)? != *shown {
        return Err(GitError::new(
            CHANGED,
            "刚刚有变化，这一次没有删。看一下上面的新内容，确定的话再点一次",
        ));
    }
    worktree_ops::delete_worktree(path, worktree, force)
}

type Done = Rc<dyn Fn(DeletedWorktree, &mut App)>;

pub struct Setup {
    pub path: String,
    pub name: String,
    pub worktree: String,
    pub local: Entity<LocalChanges>,
    pub nudge: Option<Nudge>,
    pub done: Done,
}

pub struct DeleteWorktree {
    setup: Setup,
    shown: Option<WorktreeDeleteInfo>,
    error: Option<String>,
    /// 引擎说过有改动或已损坏、用户看过说明了
    force: bool,
    busy: bool,
    holders: Option<Entity<Holders>>,
    dialog: Option<DialogId>,
}

pub fn open(setup: Setup, window: &mut Window, cx: &mut App) {
    let view = cx.new(|_| DeleteWorktree {
        setup,
        shown: None,
        error: None,
        force: false,
        busy: false,
        holders: None,
        dialog: None,
    });
    view.update(cx, |this, cx| this.load(cx));
    let shown = view.clone();
    let id = window.open_dialog(cx, move |dialog, _, _| {
        let busy = view.clone();
        dialog
            .width(px(560.))
            .title("Delete Worktree")
            .overlay_closable(false)
            .close_button(false)
            // Enter 不执行：要删必须去按那个按钮
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, _, cx| !busy.read(cx).busy)
            .child(view.clone())
    });
    shown.update(cx, |this, _| this.dialog = Some(id));
}

impl DeleteWorktree {
    fn load(&mut self, cx: &mut Context<Self>) {
        let (path, worktree) = (self.setup.path.clone(), self.setup.worktree.clone());
        let work = cx
            .background_executor()
            .spawn(async move { worktree_ops::worktree_delete_info(&path, &worktree) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(info) => this.shown = Some(info),
                    Err(e) => {
                        this.shown = None;
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ending(&self, cx: &App) -> bool {
        self.holders.as_ref().is_some_and(|h| h.read(cx).ending())
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.shown.clone() else {
            return;
        };
        if self.busy || self.ending(cx) {
            return;
        }
        cx.notify();
        let ticket = self
            .setup
            .local
            .update(cx, |local, cx| local.begin_outside_write(cx));
        let Some(ticket) = ticket else {
            self.error = Some("上一次操作还没完成，稍后再试".to_string());
            return;
        };
        self.busy = true;
        self.error = None;
        // 列表留着，免得一点删除就闪没；结果回来再换
        if let Some(holders) = &self.holders {
            holders.update(cx, |h, cx| {
                h.locked = true;
                cx.notify();
            });
        }
        let (path, worktree) = (self.setup.path.clone(), self.setup.worktree.clone());
        let force = self.force;
        let work = cx
            .background_executor()
            .spawn(async move { run(&path, &worktree, &shown, force) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.holders = None;
                cx.notify();
                let ok = result.is_ok();
                this.setup
                    .local
                    .update(cx, |local, cx| local.end_outside_write(ticket, ok, cx));
                if let Some(nudge) = &this.setup.nudge {
                    nudge.changed();
                }
                match result {
                    Ok(deleted) => {
                        if let Some(id) = this.dialog {
                            window.close_dialog_by_id(id, cx);
                        }
                        // 等这次更新结束再告诉主窗口，它可能正要读这个框
                        let done = this.setup.done.clone();
                        cx.defer(move |cx| done(deleted, cx));
                    }
                    Err(e) => {
                        match e.code.as_str() {
                            // 这两种确认之后可以继续；锁住的再点也没用
                            "worktree_dirty" | "worktree_broken" => this.force = true,
                            "worktree_busy" => {
                                let (path, tree) =
                                    (this.setup.path.clone(), this.setup.worktree.clone());
                                let holders = cx.new(|cx| Holders::new(path, tree, cx));
                                cx.observe(&holders, |_, _, cx| cx.notify()).detach();
                                this.holders = Some(holders);
                            }
                            CHANGED => {
                                this.force = false;
                                this.load(cx);
                            }
                            _ => {}
                        }
                        this.error = Some(e.message.trim_end().to_string());
                    }
                }
            });
        })
        .detach();
    }

    fn body(&self, info: &WorktreeDeleteInfo) -> Div {
        let note = |text: String| div().text_color(rgb(theme::META)).child(text);
        let kept = match info.branch.as_str() {
            "detached" | "" => String::new(),
            branch => format!("分支 {branch} 和它上面的提交不受影响。\n"),
        };
        let what = match info.only_here {
            Some(0) => None,
            Some(n) => Some(format!(
                "有 {n} 个提交不在任何分支或 tag 上，删掉之后就找不到了"
            )),
            None => Some(
                "没能查清有没有不在任何分支或 tag 上的提交，有的话删掉之后就找不到了".to_string(),
            ),
        };
        let lost = what.map(|what| {
            div().text_color(rgb(theme::ERROR)).child(format!(
                "它停在游离 HEAD 上，{what}。\n\
                 要留下的话先取消，打开这个 worktree，用 BRANCHES 旁边的「+」建一条分支。"
            ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(note(format!(
                "{kept}目录会搬到主仓库的 .worktrees/.trash-v2，那里只留最近删的 {TRASH_KEEP} 个。\
                 被 git 忽略、超过 {} MB 的文件和目录（依赖、构建产物等）直接删掉。",
                STRIP_THRESHOLD / (1024 * 1024),
            )))
            .children(lost)
    }
}

impl Render for DeleteWorktree {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.shown.is_some() && !self.busy && !self.ending(cx);
        let status = if self.busy {
            Some("正在删除…")
        } else if self.shown.is_none() && self.error.is_none() {
            Some("正在读取…")
        } else {
            None
        };
        let label = if self.force { "仍要删除" } else { "Delete" };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(format!("删除 worktree {}", self.setup.name))
            .child(
                div()
                    .text_color(rgb(theme::META))
                    .child(self.setup.worktree.clone()),
            )
            .children(self.shown.as_ref().map(|i| self.body(i)))
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .id("delete-error")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .text_color(rgb(theme::ERROR))
                        .child(e),
                )
            })
            .children(self.holders.clone())
            .children(status.map(|s| div().text_color(rgb(theme::META)).child(s)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("delete-cancel")
                            .label("取消")
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("delete-ok")
                            .label(label)
                            .danger()
                            .disabled(!ready)
                            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                                // 双击的第二下可能正好落在刚换上的「仍要删除」上
                                if event.click_count() < 2 {
                                    this.confirm(window, cx);
                                }
                            })),
                    ),
            )
    }
}

#[cfg(test)]
#[path = "delete_worktree_tests.rs"]
mod tests;
