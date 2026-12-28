//! 删除分支的框：可以连远程分支、检出着它的 worktree 一起删。对应 Tauri 版 `DeleteBranchDialog`。
//!
//! 删什么、按什么顺序由 `jkk_view::refs::delete` 决定。动手前再读一遍：和框里写的不一样，就什么都不做。

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::branch::{self, DeleteInfo};
use jkk_core::engine::{git_read, remote_branch, worktree_ops};
use jkk_core::error::GitError;
use jkk_core::vcs::{self, Capabilities};
use jkk_view::refs::delete::{self, Choice, RemoteBranch, Step, Steps, Targets};
use jkk_view::refs::prs::PrIndex;

use crate::changes::Nudge;
use crate::holders::Holders;
use crate::local_changes::LocalChanges;
use crate::theme;

const CHANGED: &str = "delete_changed";

/// 框里写的那些是根据什么写的。
#[derive(Clone)]
pub(crate) struct Shown {
    info: DeleteInfo,
    /// 读的那一刻分支指着哪个提交
    tip: String,
}

/// 在后台线程调用。`merged` 是这条分支已合并 PR 的合并点。
pub(crate) fn read(path: &str, name: &str, merged: &[String]) -> Result<Shown, GitError> {
    let tip = git_read::resolve(path, &format!("refs/heads/{name}"))?
        .ok_or_else(|| GitError::new("branch_gone", format!("分支 {name} 已经不在了")))?;
    let info = branch::delete_info_with_merged_heads(path, name, merged)?;
    Ok(Shown { info, tip })
}

/// 用户看到的和现在的是不是一回事。做完的步骤不算。
fn same(shown: &Shown, now: &Shown, done: &[Step]) -> bool {
    let key = |s: &Shown| {
        let i = delete::without_completed(&s.info, done);
        (
            s.tip.clone(),
            (i.remote, i.remote_branch, i.worktree),
            (i.unmerged, i.compared_to, i.content_merged),
        )
    };
    key(shown) == key(now)
}

struct RealSteps<'a> {
    path: &'a str,
    name: &'a str,
}

impl Steps<GitError> for RealSteps<'_> {
    fn check_remote(&mut self, remote: &RemoteBranch) -> Result<(), GitError> {
        remote_branch::check_deletable(self.path, &remote.remote, &remote.branch)
    }
    fn delete_worktree(&mut self, path: &str, force: bool) -> Result<(), GitError> {
        worktree_ops::delete_worktree(self.path, path, force).map(|_| ())
    }
    fn delete_remote(&mut self, remote: &RemoteBranch) -> Result<(), GitError> {
        remote_branch::delete_remote_branch(self.path, &remote.remote, &remote.branch)
    }
    fn delete_local(&mut self) -> Result<(), GitError> {
        vcs::backend_for(self.path)?.delete_branch(self.name)
    }
    fn forget_gone_remote(&mut self, remote: &RemoteBranch) {
        // 要删的都删完了，清理不成不算失败；下一次 fetch --prune 也会清
        let _ = remote_branch::forget_gone_remote_branch(self.path, &remote.remote, &remote.branch);
    }
}

/// 在后台线程调用。返回这一次做完的步骤和结果。
pub(crate) fn run(
    path: &str,
    name: &str,
    merged: &[String],
    shown: &Shown,
    done: &[Step],
    targets: &Targets,
) -> (Vec<Step>, Result<(), GitError>) {
    let changed = "刚刚有变化，这一次什么都没删。看一下上面的新内容，确定的话再点一次";
    match read(path, name, merged) {
        Err(e) => (Vec::new(), Err(e)),
        Ok(now) if !same(shown, &now, done) => (Vec::new(), Err(GitError::new(CHANGED, changed))),
        Ok(_) => delete::run(targets, &mut RealSteps { path, name }),
    }
}

pub struct DeleteBranch {
    path: String,
    name: String,
    capabilities: Capabilities,
    prs: Rc<PrIndex>,
    local: Entity<LocalChanges>,
    nudge: Option<Nudge>,
    deleted: OnDeleted,
    shown: Option<Shown>,
    error: Option<String>,
    done: Vec<Step>,
    also_remote: bool,
    also_worktree: bool,
    /// 引擎说过有改动或已损坏、用户看过说明的那个 worktree。换了别的不算
    force: Option<String>,
    /// 问过远程的那几条。None 是还在问，或没问到
    probes: Vec<(RemoteBranch, Option<bool>)>,
    busy: bool,
    /// 上一次因为 worktree 被占着而没删成
    holders: Option<Entity<Holders>>,
    /// 删完按它关框：关「最上面那个」可能关到别的
    dialog: Option<DialogId>,
}

/// 删掉了哪个 worktree 目录。
type OnDeleted = Rc<dyn Fn(String, &mut App)>;

/// 框要用到的、窗口手里的东西。
pub struct Setup {
    pub path: String,
    pub capabilities: Capabilities,
    pub prs: Rc<PrIndex>,
    pub local: Entity<LocalChanges>,
    pub nudge: Option<Nudge>,
    /// 连带删掉了这个 worktree，开着它的标签页要关
    pub deleted: OnDeleted,
}

/// 打开删除 `name` 的框。
pub fn open(name: String, setup: Setup, window: &mut Window, cx: &mut App) {
    let view = cx.new(|_| DeleteBranch {
        path: setup.path,
        name,
        capabilities: setup.capabilities,
        prs: setup.prs,
        local: setup.local,
        nudge: setup.nudge,
        deleted: setup.deleted,
        shown: None,
        error: None,
        done: Vec::new(),
        also_remote: false,
        also_worktree: false,
        force: None,
        probes: Vec::new(),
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
            .title("删除分支")
            .overlay_closable(false)
            .close_button(false)
            // Enter 不执行：要删必须去按那个按钮
            .on_ok(|_, _, _| false)
            // 已经在动远程了，关掉只会让人以为取消了
            .on_cancel(move |_, _, cx| !busy.read(cx).busy)
            .child(view.clone())
    });
    shown.update(cx, |this, _| this.dialog = Some(id));
}

impl DeleteBranch {
    fn merged_heads(&self) -> Vec<String> {
        delete::merged_prs_of(self.prs.all(), &self.name)
            .iter()
            .map(|p| p.head_ref_oid.clone())
            .collect()
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let (path, name, merged) = (self.path.clone(), self.name.clone(), self.merged_heads());
        let work = cx
            .background_executor()
            .spawn(async move { read(&path, &name, &merged) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(shown) => {
                        (this.also_remote, this.also_worktree) = delete::picks_after(
                            &this.capabilities,
                            this.shown.as_ref().map(|s| &s.info),
                            &shown.info,
                            (this.also_remote, this.also_worktree),
                        );
                        this.shown = Some(shown);
                    }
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

    fn info(&self) -> Option<DeleteInfo> {
        let shown = self.shown.as_ref()?;
        Some(delete::without_completed(&shown.info, &self.done))
    }

    fn gone(&self, info: &DeleteInfo) -> bool {
        delete::remote_of(&self.capabilities, info)
            .is_some_and(|r| self.probes.contains(&(r, Some(false))))
    }

    fn targets(&self, info: &DeleteInfo) -> Targets {
        let tree = info.worktree.as_ref().map(|w| &w.path);
        delete::targets(
            &self.capabilities,
            info,
            Choice {
                also_remote: self.also_remote,
                also_worktree: self.also_worktree,
                remote_gone: self.gone(info),
                force_worktree: tree.is_some() && tree == self.force.as_ref(),
            },
        )
    }

    /// 勾上「同时删远程」时才去问远程：只删本地的人不该因此被要凭据。
    fn check_remote(&mut self, checked: bool, cx: &mut Context<Self>) {
        self.also_remote = checked;
        cx.notify();
        let remote = self.info().and_then(|i| self.targets(&i).remote);
        let Some(remote) = remote else { return };
        // 问过、正在问的不再问：每次都是一趟 SSH 握手
        if self.probes.iter().any(|(r, _)| *r == remote) {
            return;
        }
        self.probes.push((remote.clone(), None));
        let (path, asked) = (self.path.clone(), remote.clone());
        let work = cx.background_executor().spawn(async move {
            remote_branch::probe_remote_branch(&path, &asked.remote, &asked.branch)
        });
        cx.spawn(async move |this, cx| {
            let there = work.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                this.probes.retain(|(r, _)| *r != remote);
                // 没问到：下次勾选再问。已经在删了：这时改勾选，重试会悄悄跳过远程
                if there.is_none() || this.busy {
                    return;
                }
                this.probes.push((remote, there));
                if there == Some(false) {
                    this.also_remote = false;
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
        let (Some(shown), Some(info)) = (self.shown.clone(), self.info()) else {
            return;
        };
        if self.busy || self.ending(cx) {
            return;
        }
        cx.notify();
        let ticket = self
            .local
            .update(cx, |local, cx| local.begin_outside_write(cx));
        let Some(ticket) = ticket else {
            self.error = Some("上一次操作还没完成，稍后再试".to_string());
            return;
        };
        let targets = self.targets(&info);
        self.busy = true;
        self.error = None;
        if let Some(holders) = &self.holders {
            holders.update(cx, |h, cx| {
                h.locked = true;
                cx.notify();
            });
        }
        let (path, name, merged) = (self.path.clone(), self.name.clone(), self.merged_heads());
        let (done, asked) = (self.done.clone(), targets.clone());
        let work = cx
            .background_executor()
            .spawn(async move { run(&path, &name, &merged, &shown, &done, &asked) });
        cx.spawn_in(window, async move |this, cx| {
            let (done, result) = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.holders = None;
                cx.notify();
                let ok = result.is_ok();
                this.local
                    .update(cx, |local, cx| local.end_outside_write(ticket, ok, cx));
                // 失败也重读：可能已经删掉了一部分
                if let Some(nudge) = &this.nudge {
                    nudge.changed();
                }
                // 后面删远程分支还可能失败，worktree 删掉了就先说
                let tree = targets.worktree.clone();
                if let Some(tree) = tree.filter(|_| done.contains(&Step::Worktree)) {
                    let deleted = this.deleted.clone();
                    cx.defer(move |cx| deleted(tree, cx));
                }
                this.done.extend(done);
                match result {
                    Ok(()) => {
                        if let Some(id) = this.dialog {
                            window.close_dialog_by_id(id, cx);
                        }
                    }
                    Err(e) => {
                        match e.code.as_str() {
                            // 这两种确认之后可以继续；锁住、被占用的再点也没用
                            "worktree_dirty" | "worktree_broken" => this.force = targets.worktree,
                            "worktree_busy" => {
                                let path = this.path.clone();
                                this.holders = targets.worktree.map(|tree| {
                                    let holders = cx.new(|cx| Holders::new(path, tree, cx));
                                    cx.observe(&holders, |_, _, cx| cx.notify()).detach();
                                    holders
                                });
                            }
                            CHANGED => {
                                this.force = None;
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

    fn body(&self, info: &DeleteInfo, cx: &mut Context<Self>) -> Div {
        let caps = &self.capabilities;
        let note = |text: String| div().pl(px(24.)).text_color(rgb(theme::META)).child(text);
        let mut body = div().flex().flex_col().gap(px(8.));
        if let Some(upstream) = &info.upstream {
            if caps.remotes {
                let gone = self.gone(info);
                let locked = info.remote_protected || gone;
                body = body.child(
                    Checkbox::new("also-remote")
                        .label(format!("同时删除远程分支 {upstream}"))
                        .checked(self.also_remote && !locked)
                        .disabled(self.busy || locked)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.check_remote(*checked, cx)
                        })),
                );
                if info.remote_protected {
                    body = body.child(note(format!(
                        "{upstream} 是该远程的默认分支，不提供删除。本地分支照样可以删。"
                    )));
                } else if gone {
                    body = body.child(note(
                        "远程上已经没有这条分支了（多半是合并 PR 时被自动删掉的），不用再删。"
                            .to_string(),
                    ));
                }
            } else {
                body = body.child(note(format!(
                    "该分支有上游 {upstream}，但这种仓库里不管理远程分支，要删请在别处处理。"
                )));
            }
        }
        if let Some(tree) = &info.worktree {
            if caps.worktrees {
                let why = if self.also_worktree {
                    "该分支正被这个 worktree 检出，git 不允许删除被检出的分支，所以默认勾上。目录会搬到主仓库的 .worktrees/.trash-v2，过一阵才清理；其中被 git 忽略的大目录直接删掉。"
                } else {
                    "不删掉这个 worktree 的话，git 会拒绝删除该分支。"
                };
                body = body
                    .child(
                        Checkbox::new("also-worktree")
                            .label(format!("同时删除 worktree {}", tree.name))
                            .checked(self.also_worktree)
                            .disabled(self.busy || self.ending(cx))
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.also_worktree = *checked;
                                // 取消勾选等于收回确认：再勾上时要重新查一次改动
                                this.force = None;
                                // 不删它了，就不该还能去结束占着它的程序
                                this.holders = None;
                                cx.notify();
                            })),
                    )
                    .child(note(format!("{}\n{why}", tree.path)));
            } else {
                body = body.child(note(format!(
                    "该分支正被 worktree「{}」检出，git 不允许删除。请在别处移除它之后再来删。",
                    tree.name
                )));
            }
        }
        body.children(delete::unmerged_note(info, self.prs.all()).map(|n| {
            div()
                .text_color(rgb(if n.danger { theme::ERROR } else { theme::META }))
                .child(n.text)
        }))
    }
}

impl Render for DeleteBranch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let info = self.info();
        let targets = info.as_ref().map(|i| self.targets(i)).unwrap_or_default();
        let ready = info.is_some() && !self.busy && !self.ending(cx);
        let done = self.done.iter().map(|s| match s {
            Step::Worktree => "worktree",
            Step::Remote => "远程分支",
        });
        let done = done.collect::<Vec<_>>().join("、");
        let status = if self.busy && targets.remote.is_some() {
            Some("正在联系远程…".to_string())
        } else if self.busy {
            Some("正在删除…".to_string())
        } else if info.is_none() && self.error.is_none() {
            Some("正在读取…".to_string())
        } else if !done.is_empty() {
            Some(format!("已经删除：{done}。重试只做剩下的步骤。"))
        } else {
            None
        };
        let label = if targets.force_worktree {
            "仍要删除"
        } else {
            "删除"
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(format!("删除本地分支 {}", self.name))
            .children(info.as_ref().map(|i| self.body(i, cx)))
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
#[path = "delete_branch_tests.rs"]
mod tests;
