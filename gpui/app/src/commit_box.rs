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
use jkk_core::engine::diff;
use jkk_core::engine::git_read;
use jkk_core::engine::path::normalize;
use jkk_core::engine::svn_config::BASELINE_BRANCH;
use jkk_core::engine::svn_local_only_edit::with_trailer;
use jkk_core::error::GitError;
use jkk_core::vcs::{self, RepoKind};
use jkk_view::changes::commit::{
    commit_gate, enter_action, refuse_kind, Draft, Drafts, EnterAction, Field, Gate,
    NO_AMEND_BASELINE,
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
    /// 见 [`Draft::local_only`]
    local_only: Option<bool>,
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
            local_only: None,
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
            local_only: self.local_only,
        }
    }

    pub(super) fn fill(
        &mut self,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<LocalChanges>,
    ) {
        self.amend = draft.amend;
        self.local_only = draft.local_only;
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

/// 混合仓库里 HEAD 那个提交的来历。普通 git 仓库两样都是 false。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SvnHead {
    pub on_baseline: bool,
    /// 带着「仅本地，不交付」的标记
    pub local_only: bool,
}

pub(super) fn svn_head(repo: &str) -> SvnHead {
    if vcs::detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return SvnHead::default();
    }
    let base = format!("refs/heads/{BASELINE_BRANCH}");
    SvnHead {
        // 基线丢了时读不出来：那时也没有基线可改
        on_baseline: git_read::is_ancestor(repo, "HEAD", &base).unwrap_or(false),
        local_only: git_read::commit_message(repo, "HEAD")
            .is_ok_and(|m| is_local_only(&String::from_utf8_lossy(&m))),
    }
}

/// 哪一行算标记由引擎说了算，交付时用的是同一条规则。
fn is_local_only(message: &str) -> bool {
    let mark = |line: &str| !line.trim().is_empty() && with_trailer(line, false).is_empty();
    message.lines().any(mark)
}

/// 按「仅本地」的勾加上标记。没动过这个勾时，修改带标记的提交要把标记留下：
/// 丢了的话，下次交付就会把本地补丁发到 SVN 上。在后台线程调用。
pub(super) fn mark_local(repo: &str, message: String, draft: &Draft) -> String {
    let head = svn_head_if(repo, draft.amend);
    if vcs::detect_repo_kind(repo) == RepoKind::SvnHybrid
        && draft.local_only.unwrap_or(head.local_only)
    {
        with_trailer(&message, true)
    } else {
        message
    }
}

fn svn_head_if(repo: &str, wanted: bool) -> SvnHead {
    if wanted {
        svn_head(repo)
    } else {
        SvnHead::default()
    }
}

/// 在后台线程调用。
pub(super) fn commit(repo: &str, message: &str, amend: bool) -> Result<(), GitError> {
    // 界面上的仓库类型可能是旧的，动手前再认一次
    if let Some(why) = refuse_kind(vcs::detect_repo_kind(repo)) {
        return Err(GitError::new("commit_unsupported", why));
    }
    if svn_head_if(repo, amend).on_baseline {
        return Err(GitError::new("svn_amend_baseline", NO_AMEND_BASELINE));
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
///
/// `asked`：已经问过、用户说仍然提交的文件。之后又多出别的，就再问一次。
pub(super) fn ask_first(
    repo: &str,
    staged: &[String],
    asked: &[String],
    known: Option<Arc<Known>>,
) -> Option<Confirm> {
    let new: Vec<String> = staged
        .iter()
        .filter(|p| !asked.contains(p))
        .cloned()
        .collect();
    if new.is_empty() || vcs::detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return None;
    }
    // 被占着时的结论可能已经过时，后台要等它停稳才更新，这里不等
    let known = known.filter(|k| !k.locked());
    let status = check(repo, known).facts.status?;
    before_commit(&new, &status)?;
    before_commit(staged, &status)
}

/// 现在暂存着哪些文件，核对 SVN 用。列表可能还等着重读（文件变化引起的扫描有间隔），终端里刚 `git add` 的
/// 不在里面。只比 HEAD 和 index，不碰工作区；读不出来就用列表里的。
pub(super) fn staged_now(repo: &str, listed: Vec<String>) -> Vec<String> {
    if vcs::detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return listed;
    }
    match diff::read_status_paths(repo, &[]) {
        Ok(now) => now.staged.into_iter().map(|f| f.path).collect(),
        Err(_) => listed,
    }
}

/// 提交这件事走到了哪一步。
enum Outcome {
    /// 问什么，问的时候暂存着哪些文件
    Ask(Confirm, Vec<String>),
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
                    EnterAction::Commit => self.commit(Vec::new(), window, cx),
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

    /// `asked`：见 [`ask_first`]。
    pub(super) fn commit(
        &mut self,
        asked: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            let (repo, sent) = (repo.clone(), sent.clone());
            let known = self.svn.clone();
            let staged = self.loaded.as_ref().map(|l| &l.status.staged);
            let staged = staged.into_iter().flatten().map(|f| f.path.clone());
            let staged: Vec<String> = staged.collect();
            async move {
                let staged = staged_now(&repo, staged);
                match ask_first(&repo, &staged, &asked, known) {
                    Some(confirm) => Outcome::Ask(confirm, staged),
                    None => {
                        let message = mark_local(&repo, message, &sent);
                        Outcome::Done(commit(&repo, &message, sent.amend))
                    }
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
                    Outcome::Ask(confirm, staged) => {
                        this.sync.cancel_write(ticket);
                        return this.ask_commit(&repo, confirm, staged, window, cx);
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
        staged: Vec<String>,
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
                this.commit(staged.clone(), window, cx);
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
                        // 之前取消过勾也不算数：换了要改的提交，重新看它带不带标记
                        if this.commit_box.local_only == Some(false) {
                            this.commit_box.local_only = None;
                        }
                        cx.notify();
                    })),
            )
            .children((loaded.kind == RepoKind::SvnHybrid).then(|| {
                let checked = self
                    .commit_box
                    .local_only
                    .unwrap_or(amend && loaded.head.local_only);
                Checkbox::new("local-only")
                    .label("仅本地，不提交到 SVN")
                    .small()
                    .text_size(px(12.))
                    .checked(checked)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.commit_box.local_only = Some(*checked);
                        cx.notify();
                    }))
            }))
            .child(
                Button::new("commit")
                    .label(label)
                    .primary()
                    .w_full()
                    .disabled(!self.can_commit(cx))
                    .tooltip("Ctrl+Enter")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.commit(Vec::new(), window, cx)),
                    ),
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
