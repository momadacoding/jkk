//! 对某一条提交做的操作：打 tag、cherry-pick、revert、导出 patch。
//!
//! 不走 `trait Vcs`，每个函数自己拦 SVN 混合仓库（第 69 条）。

use crate::engine::git_cli::run_git;
use crate::error::Result;

/// 在某条提交上打一个轻量 tag。
pub fn create_tag(path: &str, name: &str, rev: &str) -> Result<()> {
    crate::vcs::require_capability(path, "tag", |c| c.tags)?;
    // 不带 -f：同名 tag 已存在时让 git 报错，静默改写一个 tag 的指向
    // 是能把别人已经拉走的引用悄悄挪位置的操作
    // `--`：名字填成 `-d` 时，不带它就成了删掉 rev 那个 tag
    run_git(path, &["tag", "--", name, rev])?;
    Ok(())
}

/// 把一条提交摘到当前分支上。
pub fn cherry_pick(path: &str, rev: &str) -> Result<()> {
    crate::vcs::require_capability(path, "cherry-pick", |c| c.cherry_pick)?;
    run_git(path, &["cherry-pick", rev])?;
    Ok(())
}

/// 生成一条撤销指定提交的新提交。
pub fn revert(path: &str, rev: &str) -> Result<()> {
    // 它移动 HEAD 并重写工作目录，是不折不扣的写操作（spec §5.1），
    // 却不走 `trait Vcs`——`vcs/svn.rs` 上那 12 个守卫拦不到它。
    // 2026-09-25 独立 review 抓到：`commitActions.ts` 的能力过滤只关掉
    // `new-tag` / `cherry-pick` / `save-patch`，revert 走 `?? true`，
    // 在 SVN 混合仓库上是**完全可用**的。
    crate::engine::svn_lock::assert_not_syncing(path)?;
    // HEAD 停在基线上时 revert 会移动 `svn/base`（第 70 条）。只在混合仓库里查：
    // 普通 git 仓库里叫这个名字的分支就是一条普通分支
    if crate::vcs::detect_repo_kind(path) == crate::vcs::RepoKind::SvnHybrid {
        // 按组提交停在半路、磁盘上还是只含一组改动的版本时，先恢复再动 HEAD。撤销的提交没碰那些
        // 文件时 git 不会拦
        crate::engine::svn_group_commit::refuse_while_files_at_target(path)?;
        crate::vcs::svn::refuse_while_on_baseline(path)?;
    }
    // --no-edit：GUI 里没有终端，不加这个 git 会拉起编辑器等一个永远不会来的输入
    run_git(path, &["revert", "--no-edit", rev])?;
    Ok(())
}

/// 把一条提交导出成 `git am` 能回放的 .patch 文件。
///
/// 用 `format-patch --stdout` 自己写文件，而不是让 git 往目录里生成：
/// git 会按提交说明自动编号命名，用户在存盘框里选的文件名就白选了。
pub fn save_patch(path: &str, rev: &str, out: &str) -> Result<()> {
    crate::vcs::require_capability(path, "导出 patch", |c| c.patches)?;
    // -1 限定只导出这一条，不带上它的祖先
    let patch =
        crate::engine::git_cli::run_git_bytes(path, &["format-patch", "-1", "--stdout", rev])?;
    std::fs::write(out, patch)?;
    Ok(())
}
