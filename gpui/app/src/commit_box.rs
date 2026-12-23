//! 本地改动下方的提交框。能不能提交、按 Enter 做什么由 `jkk_view::changes::commit` 决定。
//!
//! 提交也算一次写入，和暂存共用 [`super::Sync`]：暂存没完不能提交，提交没完不能暂存，
//! 按住 Ctrl+Enter 不放也不会提交两次。
//!
//! 不登记成自己的 index 写入：提交图要靠监听看到新提交。

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use jkk_core::engine::path::normalize;
use jkk_core::error::GitError;
use jkk_core::vcs;
use jkk_view::changes::commit::{
    commit_gate, enter_action, refuse_kind, Draft, Drafts, EnterAction, Field, Gate,
};

use super::{Loaded, LocalChanges};
use crate::theme;

pub(super) struct CommitBox {
    subject: Entity<InputState>,
    description: Entity<TextareaState>,
    amend: bool,
    /// 换走的仓库里还没提交的说明
    drafts: Drafts,
    /// 换走之后才失败的提交，切回来时说
    failures: HashMap<String, String>,
    /// 正在提交的仓库
    committing: Vec<String>,
}

impl CommitBox {
    pub(super) fn new(window: &mut Window, cx: &mut Context<LocalChanges>) -> Self {
        let subject = cx.new(|cx| InputState::new(window, cx).placeholder("Commit subject"));
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(2)
                .placeholder("Description")
        });
        cx.subscribe_in(&subject, window, |this, _, event, window, cx| {
            this.commit_input(Field::Subject, event, window, cx);
        })
        .detach();
        cx.subscribe_in(&description, window, |this, _, event, window, cx| {
            this.commit_input(Field::Description, event, window, cx);
        })
        .detach();
        CommitBox {
            subject,
            description,
            amend: false,
            drafts: Drafts::default(),
            failures: HashMap::new(),
            committing: Vec::new(),
        }
    }

    fn draft(&self, cx: &App) -> Draft {
        Draft {
            subject: self.subject.read(cx).value().to_string(),
            description: self.description.read(cx).value().to_string(),
            amend: self.amend,
        }
    }

    fn fill(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<LocalChanges>) {
        self.amend = draft.amend;
        self.subject
            .update(cx, |s, cx| s.set_value(draft.subject, window, cx));
        self.description
            .update(cx, |s, cx| s.set_value(draft.description, window, cx));
    }

    /// 收起 `from` 的说明，摆出 `to` 的。返回 `to` 上次没提交上的原因。
    pub(super) fn switch(
        &mut self,
        from: Option<&str>,
        to: Option<&str>,
        window: &mut Window,
        cx: &mut Context<LocalChanges>,
    ) -> Option<String> {
        if let Some(from) = from {
            let draft = self.draft(cx);
            self.drafts.put(from, draft);
        }
        let draft = to.map(|to| self.drafts.take(to)).unwrap_or_default();
        self.fill(draft, window, cx);
        self.failures.remove(&normalize(to?))
    }

    /// 输入法正在组字。这时的 Enter 是选字。
    fn composing(&self, field: Field, cx: &App) -> bool {
        match field {
            Field::Subject => self.subject.read(cx).is_composing(),
            Field::Description => self.description.read(cx).is_composing(),
        }
    }
}

/// 在后台线程调用。
pub(super) fn commit(repo: &str, message: &str, amend: bool) -> Result<(), GitError> {
    // 界面上的仓库类型可能是旧的，动手前再认一次
    if let Some(why) = refuse_kind(vcs::detect_repo_kind(repo)) {
        return Err(GitError::new("commit_unsupported", why));
    }
    vcs::backend_for(repo)?.commit(message, amend).map_err(|e| {
        if e.message.trim().is_empty() {
            // git 有时只在 stdout 说原因，引擎拿到的是空的
            GitError::new(
                &e.code,
                "git 没有说明原因。可能没有东西可提交，或者被提交钩子拦下了",
            )
        } else {
            e
        }
    })
}

impl LocalChanges {
    fn gate(&self, loaded: &Loaded) -> Gate {
        commit_gate(loaded.facts(), self.commit_box.amend)
    }

    /// 按钮和 Ctrl+Enter 共用这一个判断。
    fn can_commit(&self, cx: &App) -> bool {
        !self.sync.busy()
            && !self.commit_box.subject.read(cx).value().trim().is_empty()
            && self
                .loaded
                .as_ref()
                .is_some_and(|l| self.gate(l).blocked.is_none())
    }

    fn commit_input(
        &mut self,
        field: Field,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // 标题从空变成有字，按钮要跟着亮
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } if self.commit_box.composing(field, cx) => {}
            InputEvent::PressEnter { secondary, shift } => {
                match enter_action(field, *secondary, *shift, self.can_commit(cx)) {
                    EnterAction::Commit => self.commit(window, cx),
                    EnterAction::FocusDescription => self
                        .commit_box
                        .description
                        .update(cx, |s, cx| s.focus(window, cx)),
                    EnterAction::Nothing => {}
                }
            }
            InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_commit(cx) {
            return;
        }
        let sent = self.commit_box.draft(cx);
        let (Some(message), Some(repo)) = (sent.message(), self.sync.repo().map(str::to_string))
        else {
            return;
        };
        let Some(ticket) = self.sync.begin_write(None) else {
            return;
        };
        self.write_error = None;
        self.commit_box.committing.push(repo.clone());
        let work = cx.background_executor().spawn({
            let (repo, amend) = (repo.clone(), sent.amend);
            async move { commit(&repo, &message, amend) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                cx.notify();
                let boxed = &mut this.commit_box;
                if let Some(i) = boxed.committing.iter().position(|r| *r == repo) {
                    boxed.committing.remove(i);
                }
                let here = this.sync.end_write(ticket, result.is_ok());
                // 没提交上的，写好的说明留着
                if result.is_ok() {
                    if here {
                        // 等结果时又在写的不能碰：重设内容会让光标跳走、打断组字
                        let now = this.commit_box.draft(cx);
                        let left = now.clone().after_commit(&sent);
                        if left != now {
                            this.commit_box.fill(left, window, cx);
                        }
                    } else {
                        this.commit_box.drafts.committed(&repo, &sent);
                    }
                }
                if here {
                    this.write_error = result.err().map(|e| e.message);
                    this.refresh(cx);
                } else if let Err(e) = result {
                    this.commit_box
                        .failures
                        .insert(normalize(&repo), format!("上次提交：{}", e.message));
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn commit_panel(&self, loaded: &Loaded, cx: &mut Context<Self>) -> Div {
        let gate = self.gate(loaded);
        let has_head = loaded.has_head;
        let amend = self.commit_box.amend;
        let committing = self
            .sync
            .repo()
            .is_some_and(|repo| self.commit_box.committing.iter().any(|r| r == repo));
        let label = if committing {
            "提交中…".to_string()
        } else {
            gate.label
        };
        // 这一行始终占着：时有时无的话，提交按钮会在鼠标下面跳走
        let hint = gate
            .blocked
            .or(gate.note)
            .unwrap_or_else(|| "标题里按 Enter 写正文，Ctrl+Enter 提交".to_string());
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(6.))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                Input::new(&self.commit_box.subject)
                                    .small()
                                    .text_size(px(12.)),
                            )
                            .child(
                                Textarea::new(&self.commit_box.description)
                                    .small()
                                    .text_size(px(12.)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(130.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                Button::new("commit")
                                    .label(label)
                                    .primary()
                                    .small()
                                    .disabled(!self.can_commit(cx))
                                    .tooltip("Ctrl+Enter")
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.commit(window, cx)),
                                    ),
                            )
                            .child(
                                Checkbox::new("amend")
                                    .label("Amend")
                                    .small()
                                    .text_size(px(12.))
                                    .checked(amend)
                                    // 已经勾着的仍可取消：勾完才切到没有提交的分支
                                    .disabled(!has_head && !amend)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.commit_box.amend = *checked;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .min_h(px(16.))
                    .text_color(rgb(theme::META))
                    .child(hint),
            )
    }
}
