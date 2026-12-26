//! 检出到分支、tag 或某条提交。流程在 `ops`。

use jkk_core::engine::{remote_branch, svn_follow};
use jkk_core::error::GitError;
use jkk_core::vcs::{self, RepoKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// 本地分支
    Branch(String),
    /// 远程分支，如 `origin/x`：建一条跟踪它的本地分支再切过去
    Remote(String),
    /// tag，会进入游离 HEAD
    Tag(String),
    /// 某条提交（完整提交号），会进入游离 HEAD
    Commit(String),
}

impl Target {
    /// 检出后该亮起来的行。远程分支检出后落在哪条本地分支上由引擎定，这里不猜。
    pub fn key(&self) -> Option<String> {
        match self {
            Target::Branch(name) => Some(format!("refs/heads/{name}")),
            Target::Tag(name) => Some(format!("refs/tags/{name}")),
            Target::Remote(_) | Target::Commit(_) => None,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Target::Branch(name) | Target::Remote(name) | Target::Tag(name) => name.clone(),
            Target::Commit(hash) => crate::text::short_hash(hash),
        }
    }
}

/// 在后台线程调用。
pub fn run(path: &str, target: &Target) -> Result<(), GitError> {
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
        Target::Commit(hash) => vcs::backend_for(path)?.checkout(hash)?,
    }
    Ok(())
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

#[cfg(test)]
#[path = "checkout_tests.rs"]
mod tests;
