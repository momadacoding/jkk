//! 本地改动下方的提交框。能不能提交、按 Enter 做什么由 `jkk_view::changes::commit` 决定。
//!
//! 提交也算一次写入，和暂存共用 [`super::Sync`]：暂存没完不能提交，提交没完不能暂存，
//! 按住 Ctrl+Enter 不放也不会提交两次。
//!
//! 不登记成自己的 index 写入：提交图要靠监听看到新提交。

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::*;
use jkk_core::engine::path::normalize;
use jkk_core::error::GitError;
use jkk_core::vcs::{self, RepoKind};
use jkk_view::changes::commit::{
    commit_gate, enter_action, refuse_kind, Draft, Drafts, EnterAction, Field, Gate,
};

use jkk_view::changes::confirm::Confirm;
use jkk_view::svn::before_commit;

use super::{Loaded, LocalChanges, WriteFailed};
use crate::ops::explain_svn;
use crate::svn_state::{check, Known};
use crate::{ask, theme};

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
        let subject = cx.new(|cx| InputState::new(window, cx).placeholder("提交说明"));
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(2)
                .placeholder("补充说明（可不填）")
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

    pub(super) fn draft(&self, cx: &App) -> Draft {
        Draft {
            subject: self.subject.read(cx).value().to_string(),
            description: self.description.read(cx).value().to_string(),
            amend: self.amend,
        }
    }

    pub(super) fn fill(
        &mut self,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<LocalChanges>,
    ) {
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
    let result = vcs::backend_for(repo)?.commit(message, amend);
    result.map_err(explain_svn).map_err(|e| {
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

/// 暂存的文件里有 SVN 带进来、还没跟进的内容时，要先问。
///
/// 现查一遍，不用横幅上的结论：刚在别处更新完就切回来提交，横幅可能还没跟上。
/// 查不成不拦提交，这只是提醒。在后台线程调用。
fn question(repo: &str, staged: &[String], known: Option<Arc<Known>>) -> Option<Confirm> {
    if staged.is_empty() || vcs::detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return None;
    }
    before_commit(staged, &check(repo, known).facts.status?)
}

/// 提交这件事走到了哪一步。
enum Outcome {
    Ask(Confirm),
    Done(Result<(), GitError>),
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
                    EnterAction::Commit => self.commit(false, window, cx),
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

    /// `asked`：已经问过，用户说仍然提交。
    pub(super) fn commit(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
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
            let known = self.svn.clone();
            let staged = self.loaded.as_ref().map(|l| &l.status.staged);
            let staged = staged.into_iter().flatten().map(|f| f.path.clone());
            let staged: Vec<String> = staged.collect();
            async move {
                let ask = (!asked).then(|| question(&repo, &staged, known)).flatten();
                match ask {
                    Some(confirm) => Outcome::Ask(confirm),
                    None => Outcome::Done(commit(&repo, &message, amend)),
                }
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                cx.notify();
                let boxed = &mut this.commit_box;
                if let Some(i) = boxed.committing.iter().position(|r| *r == repo) {
                    boxed.committing.remove(i);
                }
                let result = match outcome {
                    Outcome::Done(result) => result,
                    Outcome::Ask(confirm) => {
                        this.sync.cancel_write(ticket);
                        return this.ask_commit(&repo, confirm, window, cx);
                    }
                };
                if let Err(e) = &result {
                    cx.emit(WriteFailed(format!("没有提交：{}", e.message)));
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

    fn ask_commit(
        &mut self,
        repo: &str,
        confirm: Confirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.sync.repo().is_some_and(|r| r == repo);
        // 切走了，或等的时候开了别的框：不盖上去
        if !here || !self.visible || window.has_active_dialog(cx) {
            let why = "暂存的文件里有还没跟进的 SVN 新内容，要先确认，但等的时候切到了别处。要的话再提交一次";
            cx.emit(WriteFailed(format!("没有提交：{why}")));
            if here {
                self.write_error = Some(why.to_string());
            } else {
                let failures = &mut self.commit_box.failures;
                failures.insert(normalize(repo), format!("上次提交：{why}"));
            }
            return;
        }
        let this = cx.weak_entity();
        let session = self.sync.session();
        ask::confirm(confirm, true, window, cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.sync.session() != session {
                    return;
                }
                if !this.can_commit(cx) {
                    this.write_error =
                        Some("没有提交：确认的时候情况变了，请再提交一次".to_string());
                    return cx.notify();
                }
                this.commit(true, window, cx);
            });
        });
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
            .gap(px(8.))
            .p(px(10.))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .child(
                Input::new(&self.commit_box.subject)
                    .small()
                    .text_size(px(12.)),
            )
            .child(
                Textarea::new(&self.commit_box.description)
                    .small()
                    .text_size(px(12.)),
            )
            .child(
                Checkbox::new("amend")
                    .label("修改上一个提交")
                    .small()
                    .text_size(px(12.))
                    .checked(amend)
                    // 已经勾着的仍可取消：勾完才切到没有提交的分支
                    .disabled(!has_head && !amend)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.commit_box.amend = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("commit")
                    .label(label)
                    .primary()
                    .w_full()
                    .disabled(!self.can_commit(cx))
                    .tooltip("Ctrl+Enter")
                    .on_click(cx.listener(|this, _, window, cx| this.commit(false, window, cx))),
            )
            .child(
                div()
                    // 栏窄时会折成两行。一直占着两行，按钮才不会上下跳
                    .min_h(px(32.))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(rgb(theme::META))
                    .child(hint),
            )
    }
}
