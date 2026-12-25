//! 对分支、tag、提交动手：后台执行，做完让图、改动、侧边栏都重读，结果用提示条说。

use gpui_kit::*;
use jkk_core::engine::{commit_ops, git_read, remote, remote_branch, repo};
use jkk_core::error::GitError;
use jkk_core::vcs;
use jkk_view::graph::workdir::WORKDIR_ID;

use crate::checkout::{self, Target};
use crate::text::short_hash;
use crate::{JkkWindow, Load, Notice};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Checkout(Target),
    /// `start` 是 ref 全名或完整提交号；None 是当前 HEAD
    NewBranch {
        name: String,
        start: Option<String>,
    },
    RenameBranch {
        old: String,
        new: String,
    },
    NewTag {
        name: String,
        hash: String,
    },
    PushTag(String),
    /// 如 `origin/x`
    DeleteRemote(String),
    CherryPick(String),
    Revert(String),
    SavePatch {
        hash: String,
        out: String,
    },
}

impl Op {
    /// 做的是什么，前面加「正在」「没有」都通。
    fn what(&self) -> String {
        match self {
            Op::Checkout(target) => format!("切换到 {}", target.name()),
            Op::NewBranch { name, .. } => format!("新建分支 {name}"),
            Op::RenameBranch { old, new } => format!("把 {old} 改名为 {new}"),
            Op::NewTag { name, .. } => format!("新建 tag {name}"),
            Op::PushTag(name) => format!("推送 tag {name}"),
            Op::DeleteRemote(name) => format!("删除远程分支 {name}"),
            Op::CherryPick(hash) => format!("完成 Cherry Pick {}", short_hash(hash)),
            Op::Revert(hash) => format!("完成 Revert {}", short_hash(hash)),
            Op::SavePatch { out, .. } => format!("保存补丁 {out}"),
        }
    }

    /// 界面上看不出来做没做完的，做完说一声。
    fn done(&self) -> Option<String> {
        match self {
            Op::PushTag(_) | Op::DeleteRemote(_) | Op::SavePatch { .. } => {
                Some(format!("已{}", self.what()))
            }
            // 图和侧边栏自己会变。多一条提示反而把图往下推一行
            _ => None,
        }
    }

    /// 要和暂存、提交抢 git 的锁。连远程的可能跑几分钟，又不碰工作区，不该挡住暂存。
    fn exclusive(&self) -> bool {
        !matches!(
            self,
            Op::PushTag(_) | Op::DeleteRemote(_) | Op::SavePatch { .. }
        )
    }

    fn moves_head(&self) -> bool {
        matches!(self, Op::Checkout(_) | Op::CherryPick(_) | Op::Revert(_))
    }
}

/// 在后台线程调用。返回做完之后 HEAD 的提交；读不到时为空，操作本身已经成功。
pub fn run(path: &str, op: &Op) -> Result<String, GitError> {
    match op {
        Op::Checkout(target) => checkout::run(path, target)?,
        Op::NewBranch { name, start } => {
            vcs::backend_for(path)?.create_branch(name, start.as_deref())?;
        }
        Op::RenameBranch { old, new } => vcs::backend_for(path)?.rename_branch(old, new)?,
        Op::NewTag { name, hash } => commit_ops::create_tag(path, name, hash)?,
        Op::PushTag(name) => remote::push_tag(path, name)?,
        Op::DeleteRemote(name) => remote_branch::delete_remote_ref(path, name)?,
        Op::CherryPick(hash) => {
            let before = repo::state(path)?;
            commit_ops::cherry_pick(path, hash).map_err(|e| stopped_halfway(path, before, e))?;
        }
        Op::Revert(hash) => {
            let before = repo::state(path)?;
            commit_ops::revert(path, hash).map_err(|e| stopped_halfway(path, before, e))?;
        }
        Op::SavePatch { hash, out } => commit_ops::save_patch(path, hash, out)?,
    }
    Ok(repo::open(path).map(|r| r.head_hash).unwrap_or_default())
}

/// 有冲突时 git 停在半路，要说清仓库现在的样子。
///
/// `before` 是动手前的状态。原来就停着的不归这次管：叫人去 Abort 会丢掉上一次解好的冲突。
fn stopped_halfway(path: &str, before: &str, e: GitError) -> GitError {
    if before != "normal" || !repo::state(path).is_ok_and(|s| s != "normal") {
        return e;
    }
    // 改动已经在当前分支上、或提交被 hook 拦下，也会停住
    let todo = if git_read::unmerged_paths(path).is_ok_and(|p| p.is_empty()) {
        "没有冲突，原因见下面 git 的说明。现在提交就算完成，改动已经在当前分支上时会多一个空提交"
    } else {
        "多半是有冲突。解决冲突、暂存之后提交就算完成"
    };
    GitError::new(
        &e.code,
        format!(
            "仓库停在半路，{todo}；\
             要放弃的话，这个窗口还做不到，请到正式版里点 Abort。\n{}",
            e.message
        ),
    )
}

impl JkkWindow {
    pub fn start(&mut self, op: Op, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        cx.notify();
        let ticket = if op.exclusive() {
            self.local
                .update(cx, |local, cx| local.begin_outside_write(cx))
        } else {
            None
        };
        let again = self.running.iter().any(|(_, running)| *running == op);
        if again || (op.exclusive() && ticket.is_none()) {
            self.notice = Some(Notice::passing("上一次操作还没完成，稍后再试"));
            return;
        }
        self.notice = None;
        self.follow = None;
        // 现在就记下：命令返回之前，监听可能已经让图重读过了
        let before = match &self.load {
            Load::Loaded(model) => model.head.clone(),
            _ => None,
        };
        let opened = self.opened;
        self.op_seq += 1;
        let seq = self.op_seq;
        self.running.push((seq, op.clone()));
        let (repo, asked) = (path.clone(), op.clone());
        let work = cx
            .background_executor()
            .spawn(async move { run(&path, &asked) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                cx.notify();
                let here = this.opened == opened;
                if let Some(ticket) = ticket {
                    let ok = result.is_ok();
                    this.local
                        .update(cx, |local, cx| local.end_outside_write(ticket, ok, cx));
                }
                if here {
                    this.running.retain(|(n, _)| *n != seq);
                    // 失败也重读：git 可能停在半路
                    this.reread(cx);
                }
                match result {
                    Ok(head) if here => {
                        this.drop_passing_notice(cx);
                        if let Some(done) = op.done() {
                            this.notice = Some(Notice::done(done));
                        }
                        if op.moves_head() && before.as_deref() != Some(head.as_str()) {
                            let key = match &op {
                                Op::Checkout(target) => target.key(),
                                _ => None,
                            };
                            this.follow_head(head, key, cx);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        // 已经换到别的仓库：失败仍然要说，不然没人知道
                        let place = if here {
                            String::new()
                        } else {
                            format!("{repo} ")
                        };
                        this.notice = Some(Notice::error(format!(
                            "{place}没有{}：{}",
                            op.what(),
                            e.message.trim_end(),
                        )));
                    }
                }
            });
        })
        .detach();
    }

    /// 工具栏上那句「正在…」。
    pub fn doing(&self) -> Option<String> {
        let (_, op) = self.running.last()?;
        Some(format!("正在{}…", op.what()))
    }

    /// HEAD 移动之后让图跟过去。正在看工作区的改动时不打断。
    fn follow_head(&mut self, head: String, key: Option<String>, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(WORKDIR_ID) {
            return;
        }
        self.sidebar.update(cx, |sidebar, cx| match key {
            Some(key) => sidebar.light(key, cx),
            None => sidebar.unlight(cx),
        });
        if !self.reveal(&head, cx) {
            // 新来的提交，旧图里没有：等图读回来再跟
            self.follow = Some(head);
        }
    }
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;
