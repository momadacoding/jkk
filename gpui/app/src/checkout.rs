//! 检出：从侧边栏发起，后台执行，做完让图、改动、侧边栏都重读。

use gpui_kit::*;
use jkk_core::engine::{remote_branch, repo, svn_follow};
use jkk_core::error::GitError;
use jkk_core::vcs::{self, RepoKind};
use jkk_view::graph::workdir::WORKDIR_ID;

use crate::{JkkWindow, Load, Notice};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// 本地分支
    Branch(String),
    /// 远程分支，如 `origin/x`：建一条跟踪它的本地分支再切过去
    Remote(String),
    /// tag，会进入游离 HEAD
    Tag(String),
}

impl Target {
    /// 检出后该亮起来的行。远程分支检出后落在哪条本地分支上由引擎定，这里不猜。
    fn key(&self) -> Option<String> {
        match self {
            Target::Branch(name) => Some(format!("refs/heads/{name}")),
            Target::Tag(name) => Some(format!("refs/tags/{name}")),
            Target::Remote(_) => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Target::Branch(name) | Target::Remote(name) | Target::Tag(name) => name,
        }
    }
}

/// 在后台线程调用。返回检出之后 HEAD 的提交；读不到时为空，检出本身已经成功。
fn run(path: &str, target: &Target) -> Result<String, GitError> {
    match target {
        Target::Branch(name) => {
            refuse_behind_baseline(path, name)?;
            vcs::backend_for(path)?.checkout(name)?;
        }
        Target::Remote(name) => {
            remote_branch::checkout_remote_branch(path, name)?;
        }
        // 写全名：有同名分支时，短名会检出到分支上
        Target::Tag(name) => vcs::backend_for(path)?.checkout(&format!("refs/tags/{name}"))?,
    }
    Ok(repo::open(path).map(|r| r.head_hash).unwrap_or_default())
}

/// 正式版切到这种分支前会先问要不要跟进，那套流程还没搬过来。
/// 直接切过去，工作副本里的文件会退回到旧版本，所以先不让切。
fn refuse_behind_baseline(path: &str, name: &str) -> Result<(), GitError> {
    if vcs::detect_repo_kind(path) == RepoKind::SvnHybrid
        && svn_follow::branches_behind(path)?.iter().any(|b| b == name)
    {
        return Err(GitError::new(
            "gpui_branch_behind",
            "这条分支落后于 SVN 基线，切过去之前要先决定怎么跟进。\
             这个窗口还不能跟进，请到正式版里切换。",
        ));
    }
    Ok(())
}

impl JkkWindow {
    pub fn checkout(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some(path) = self.repo.as_ref().and_then(|p| p.to_str()) else {
            return;
        };
        let path = path.to_string();
        cx.notify();
        let ticket = self
            .local
            .update(cx, |local, cx| local.begin_outside_write(cx));
        let Some(ticket) = ticket else {
            self.notice = Some(Notice::passing("上一次操作还没完成，稍后再试"));
            return;
        };
        self.notice = None;
        self.follow = None;
        // 现在就记下：命令返回之前，监听可能已经让图重读过了
        let before = match &self.load {
            Load::Loaded(model) => model.head.clone(),
            _ => None,
        };
        let key = target.key();
        self.switching = Some(target.name().to_string());
        let (repo, name) = (path.clone(), target.name().to_string());
        let work = cx
            .background_executor()
            .spawn(async move { run(&path, &target) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                cx.notify();
                let ok = result.is_ok();
                let here = this
                    .local
                    .update(cx, |local, cx| local.end_outside_write(ticket, ok, cx));
                if here {
                    this.switching = None;
                    // 失败也重读：git 可能停在半路
                    this.reread(cx);
                }
                match result {
                    Ok(head) if here => {
                        this.drop_passing_notice(cx);
                        if before.as_deref() != Some(head.as_str()) {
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
                            "{place}没有切换到 {name}：{}",
                            e.message.trim_end(),
                        )));
                    }
                }
            });
        })
        .detach();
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
#[path = "checkout_tests.rs"]
mod tests;
