//! 要先问一句才能做的事：填名字、确认。从侧边栏和提交行的右键菜单来。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::merge_drivers::check_merge_drivers;
use jkk_core::engine::worktree_ops::DeletedWorktree;
use jkk_core::engine::{branch, github};
use jkk_core::vcs;
use jkk_view::changes::confirm::Confirm;
use jkk_view::graph::svn::SvnNode;
use jkk_view::refs::commit_menu::{self, CommitAction};
use jkk_view::refs::merge_risk::merge_risk;
use jkk_view::refs::prs::PrIndex;
use jkk_view::svn::group_commit::parse_group;
use jkk_view::svn::local_only::ask_mark;
use jkk_view::worktree::name;

use crate::ask::{self, Prompt};
use crate::checkout::Target;
use crate::delete_branch;
use crate::delete_worktree;
use crate::ops::Op;
use crate::sidebar::Ask;
use crate::svn_flow::SvnOp;
use crate::text::{commit_info, revision_info, short_hash};
use crate::{JkkWindow, Load, Notice, RepoEvent};

impl JkkWindow {
    pub fn repo_path(&self) -> Option<String> {
        self.repo.to_str().map(str::to_string)
    }

    /// 徽章用的 PR。要连一次网，读不到就不画，不打扰。
    pub fn load_prs(&mut self, path: String, cx: &mut Context<Self>) {
        let opened = self.opened;
        self.prs_seq += 1;
        let seq = self.prs_seq;
        let work = cx.background_executor().spawn(async move {
            let caps = vcs::backend_for(&path)?.capabilities();
            if caps.pull_requests {
                github::list_branch_prs(&path)
            } else {
                Ok(Vec::new())
            }
        });
        cx.spawn(async move |this, cx| {
            let Ok(prs) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.opened == opened && this.prs_seq == seq {
                    this.prs = Rc::new(PrIndex::new(prs));
                    let prs = this.prs.clone();
                    this.sidebar
                        .update(cx, |sidebar, cx| sidebar.set_prs(prs, cx));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 问完名字之后做。问的时候换了仓库就不做。
    fn ask_name(
        &self,
        prompt: Prompt,
        op: impl Fn(String) -> Option<Op> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (this, opened) = (cx.weak_entity(), self.opened);
        ask::prompt(prompt, window, cx, move |name, _, cx| {
            let Some(op) = op(name) else { return };
            let _ = this.update(cx, |this, cx| {
                if this.opened == opened {
                    this.start(op, cx);
                }
            });
        });
    }

    pub fn ask_first(&self, confirm: Confirm, op: Op, window: &mut Window, cx: &mut Context<Self>) {
        let (this, opened) = (cx.weak_entity(), self.opened);
        let danger =
            confirm.warning.is_some() || matches!(op, Op::Abort(_) | Op::Svn(SvnOp::Abort { .. }));
        ask::confirm(confirm, danger, window, cx, move |_, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.opened == opened {
                    this.start(op.clone(), cx);
                }
            });
        });
    }

    pub fn ask(&mut self, what: &Ask, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        match what.clone() {
            Ask::NewBranch(from) => {
                let place = from
                    .as_ref()
                    .map_or("当前位置".to_string(), |b| format!(" {b} "));
                let prompt = Prompt {
                    title: "新建分支".to_string(),
                    message: format!("从{place}新建分支，不切换过去："),
                    value: String::new(),
                    ok: "新建",
                    check: None,
                };
                // 写全名：有同名 tag 时，短名可能从 tag 开
                let start = from.map(|b| format!("refs/heads/{b}"));
                let op = move |name| {
                    let start = start.clone();
                    Some(Op::NewBranch { name, start })
                };
                self.ask_name(prompt, op, window, cx);
            }
            Ask::Rename(old) => {
                let prompt = Prompt {
                    title: "分支改名".to_string(),
                    message: format!("把分支 {old} 改名为："),
                    value: old.clone(),
                    ok: "改名",
                    check: None,
                };
                let op = move |new: String| {
                    let old = old.clone();
                    (new != old).then_some(Op::RenameBranch { old, new })
                };
                self.ask_name(prompt, op, window, cx);
            }
            Ask::DeleteRemote(name) => {
                // 删之前引擎要问远程的默认分支，是一整趟握手。趁用户读这个框先问
                let asked = name.clone();
                cx.background_executor()
                    .spawn(async move { branch::prefetch_remote_default_for_ref(&path, &asked) })
                    .detach();
                let confirm = Confirm {
                    title: "删除远程分支".to_string(),
                    message: format!("从远程仓库删除分支 {name}？"),
                    warning: Some(
                        "远程分支是共享的，别人下次 fetch --prune 之后也会少这一条。".to_string(),
                    ),
                    ok: "删除",
                };
                self.ask_first(confirm, Op::DeleteRemote(name), window, cx);
            }
            Ask::NewWorktree => {
                let (taken, branches) = self.sidebar.read(cx).names();
                let born = matches!(&self.load, Load::Loaded(m) if m.head.is_some());
                let from = if born {
                    "从当前提交建一条同名分支"
                } else {
                    "建一条同名的空分支（这里还没有提交）"
                };
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let prompt = Prompt {
                    title: "新建工作区".to_string(),
                    message: format!("在主仓库的 .worktrees 下新建，同时{from}："),
                    value: name::default_name(now.map_or(0, |d| d.as_millis())),
                    ok: "新建",
                    check: Some(Rc::new(move |n| name::problem(n, &taken, &branches))),
                };
                self.ask_name(prompt, |name| Some(Op::NewWorktree(name)), window, cx);
            }
            Ask::DeleteWorktree { name, worktree } => {
                let (this, opened) = (cx.weak_entity(), self.opened);
                let gone = worktree.clone();
                let done = move |deleted: DeletedWorktree, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| {
                        if this.opened == opened {
                            let name = deleted.name;
                            // git 给的一半是正斜杠，混着写没法直接贴进资源管理器
                            let to = Path::new(&deleted.trash_path)
                                .components()
                                .collect::<PathBuf>();
                            let to = to.display();
                            let text = format!("已删除 worktree {name}，目录搬到了 {to}");
                            this.notice = Some(Notice::done(text));
                            cx.notify();
                        }
                        // 开着它的标签页没有目录可看了
                        cx.emit(RepoEvent::Deleted(gone.clone()));
                    });
                };
                let setup = delete_worktree::Setup {
                    path,
                    name,
                    worktree,
                    local: self.local.clone(),
                    nudge: self.nudge.clone(),
                    done: Rc::new(done),
                };
                delete_worktree::open(setup, window, cx);
            }
            Ask::Delete(name) => {
                let Some(caps) = self.sidebar.read(cx).capabilities() else {
                    return;
                };
                let this = cx.weak_entity();
                let deleted = move |tree: String, cx: &mut App| {
                    let _ = this.update(cx, |_, cx| cx.emit(RepoEvent::Deleted(tree)));
                };
                let setup = delete_branch::Setup {
                    deleted: Rc::new(deleted),
                    path,
                    capabilities: caps,
                    prs: self.prs.clone(),
                    local: self.local.clone(),
                    nudge: self.nudge.clone(),
                };
                delete_branch::open(name, setup, window, cx);
            }
        }
    }

    /// 提交行的右键菜单。打开时才算有哪些项。
    pub fn commit_menu(
        &self,
        id: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        move |menu, _, cx| {
            let opened = cx.entity();
            let entries = this.update(cx, |this, cx| {
                let caps = this.sidebar.read(cx).capabilities()?;
                let Load::Loaded(model) = &this.load else {
                    return None;
                };
                let commit = model.commits.iter().find(|c| c.id == id)?;
                let is_head = model.head.as_deref() == Some(id.as_str());
                let entries = commit_menu::entries(commit, is_head, &caps);
                let closed = cx.subscribe(&opened, |this, _, _: &DismissEvent, cx| {
                    this.menu.closed();
                    cx.notify();
                });
                this.menu.opened(&opened, closed);
                cx.notify();
                let svn = model.svn.get(&id).cloned();
                Some((entries, commit.clone(), svn, this.opened))
            });
            // 提交已经不在图上了：空菜单不会弹出来
            let Ok(Some((entries, commit, svn, opened))) = entries else {
                return menu;
            };
            entries.into_iter().fold(menu, |menu, entry| {
                let (this, commit, svn) = (this.clone(), commit.clone(), svn.clone());
                let menu = match entry.action {
                    CommitAction::Checkout
                    | CommitAction::SavePatch
                    | CommitAction::LocalOnlyOn
                    | CommitAction::LocalOnlyOff => menu.separator(),
                    _ => menu,
                };
                menu.item(
                    PopupMenuItem::new(entry.label)
                        .disabled(entry.disabled)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                if this.opened != opened {
                                    return;
                                }
                                match &svn {
                                    Some(svn) => this.copy_revision(entry.action, &commit, svn, cx),
                                    None => this.on_commit(entry.action, &commit, window, cx),
                                }
                            });
                        }),
                )
            })
        }
    }

    /// SVN 的 revision 只能复制，见 `commit_menu::entries`。
    fn copy_revision(
        &self,
        action: CommitAction,
        commit: &CommitNode,
        svn: &SvnNode,
        cx: &mut Context<Self>,
    ) {
        let text = match action {
            CommitAction::CopyHash => short_hash(&commit.id),
            _ => revision_info(commit, svn, &self.tz),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub fn on_commit(
        &mut self,
        action: CommitAction,
        commit: &CommitNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, short) = (commit.id.clone(), short_hash(&commit.id));
        match action {
            CommitAction::CopyHash => cx.write_to_clipboard(ClipboardItem::new_string(id)),
            CommitAction::CopyInfo => {
                let info = commit_info(commit, &self.tz);
                cx.write_to_clipboard(ClipboardItem::new_string(info));
            }
            CommitAction::NewBranch => {
                let prompt = Prompt {
                    title: "新建分支".to_string(),
                    message: format!("在 {short} 上新建分支，不切换过去："),
                    value: String::new(),
                    ok: "新建",
                    check: None,
                };
                let op = move |name| {
                    let start = Some(id.clone());
                    Some(Op::NewBranch { name, start })
                };
                self.ask_name(prompt, op, window, cx);
            }
            CommitAction::NewTag => {
                let prompt = Prompt {
                    title: "新建标签".to_string(),
                    message: format!("在 {short} 上新建标签："),
                    value: String::new(),
                    ok: "新建",
                    check: None,
                };
                let op = move |name| {
                    let hash = id.clone();
                    Some(Op::NewTag { name, hash })
                };
                self.ask_name(prompt, op, window, cx);
            }
            CommitAction::SavePatch => self.save_patch(id, cx),
            CommitAction::LocalOnlyOn | CommitAction::LocalOnlyOff => {
                let on = action == CommitAction::LocalOnlyOn;
                let Some(branch) = self.branch_to_edit(cx) else {
                    return;
                };
                let commit_id = id;
                let op = Op::Svn(SvnOp::MarkLocalOnly {
                    branch,
                    commit: commit_id,
                    on,
                });
                self.ask_first(ask_mark(commit, on), op, window, cx);
            }
            CommitAction::LocalOnlySplit => self.ask_split(commit, window, cx),
            CommitAction::GroupCommit => {
                let group = parse_group(&commit.message).to_string();
                self.open_group_commit(Some(group), window, cx);
            }
            CommitAction::Checkout => {
                if let Some(confirm) = commit_menu::confirm(action, commit) {
                    let op = Op::Checkout(Target::Commit(id));
                    self.ask_first(confirm, op, window, cx);
                }
            }
            CommitAction::CherryPick | CommitAction::Revert => {
                let Some(confirm) = commit_menu::confirm(action, commit) else {
                    return;
                };
                let op = if action == CommitAction::Revert {
                    Op::Revert(id)
                } else {
                    Op::CherryPick(id)
                };
                self.ask_merge(confirm, op, window, cx);
            }
        }
    }

    /// 会触发合并、但平时不用确认的：merge driver 没配好才问。
    pub fn start_merge(&mut self, op: Op, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        // 双击的第二下
        if self.checking {
            return;
        }
        self.checking = true;
        cx.notify();
        let opened = self.opened;
        let work = cx
            .background_executor()
            .spawn(async move { merge_risk(&check_merge_drivers(&path)) });
        cx.spawn_in(window, async move |this, cx| {
            let risk = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.opened != opened {
                    return;
                }
                this.checking = false;
                cx.notify();
                match risk {
                    None => this.start(op, cx),
                    Some(_) if !this.may_ask(&op.what(), window, cx) => {}
                    Some(risk) => this.ask_first(risk, op, window, cx),
                }
            });
        })
        .detach();
    }

    /// 会触发合并的：先查 merge driver 配没配，没配的话一起写进确认框。
    pub fn ask_merge(
        &mut self,
        mut confirm: Confirm,
        op: Op,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.repo_path() else { return };
        let opened = self.opened;
        let work = cx
            .background_executor()
            .spawn(async move { merge_risk(&check_merge_drivers(&path)) });
        cx.spawn_in(window, async move |this, cx| {
            let risk = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 等的时候换了仓库，或开了别的框：不盖上去
                if this.opened != opened || !this.may_ask(&op.what(), window, cx) {
                    return;
                }
                if let Some(risk) = risk {
                    let why = risk.warning.unwrap_or_default();
                    // 原来就有的警告也要留着
                    let own = confirm.warning.take().map(|w| format!("{w}\n\n"));
                    confirm.warning = Some(format!(
                        "{}{}\n{why}",
                        own.unwrap_or_default(),
                        risk.message
                    ));
                    confirm.ok = risk.ok;
                }
                this.ask_first(confirm, op, window, cx);
            });
        })
        .detach();
    }

    fn save_patch(&mut self, hash: String, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        // 默认放在仓库旁边：放进去会多出一个未跟踪文件
        let dir = Path::new(&path).parent().unwrap_or(Path::new(&path));
        let rx = cx.prompt_for_new_path(dir, Some(&format!("{}.patch", short_hash(&hash))));
        let opened = self.opened;
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(out))) = rx.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.opened != opened {
                    return;
                }
                match out.to_str() {
                    Some(out) => {
                        let out = out.to_string();
                        this.start(Op::SavePatch { hash, out }, cx);
                    }
                    None => {
                        this.notice = Some(Notice::error("保存的路径不是有效的 UTF-8"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}
