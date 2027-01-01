//! git 后端。方法体逐条委托给 `engine::*`，不搬动 engine 里的任何代码。
//!
//! 之所以是薄委托而不是把 engine 的实现搬进来：`src-tauri/tests/` 下多个测试
//! 文件直接调 `app_lib::engine::graph::load` 这类路径，搬动会连带改测试，
//! 而 Phase 0 的验收标准就是现有测试一行不改还能全绿。

use super::{Capabilities, Vcs};
use crate::engine;
use crate::engine::diff::{DiffData, DiffHunk, DiffViewOptions, StatusData, StatusPatch};
use crate::engine::graph::GraphData;
use crate::engine::repo::RepoInfo;
use crate::engine::stage_block::Sides;
use crate::engine::stash::StashEntry;
use crate::error::Result;

pub struct GitBackend {
    /// 工作目录根。原样保存调用方给的写法，不做规范化——
    /// `engine::*` 收到的一直是这个原始字符串，改写法会动到行为。
    root: String,
}

impl GitBackend {
    pub fn new(path: &str) -> Self {
        Self {
            root: path.to_string(),
        }
    }
}

impl Vcs for GitBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities::all()
    }

    fn open(&self) -> Result<RepoInfo> {
        engine::repo::open(&self.root)
    }

    fn graph(&self) -> Result<GraphData> {
        engine::graph::load(&self.root)
    }

    fn status(&self) -> Result<StatusData> {
        engine::diff::read_status(&self.root)
    }

    fn status_paths(&self, paths: &[String]) -> Result<StatusPatch> {
        engine::diff::read_status_paths(&self.root, paths)
    }

    fn diff(&self, scope: &str, view: &DiffViewOptions) -> Result<DiffData> {
        // engine 侧收 String，这里做一次转换。trait 用 &str 是为了调用方省事，
        // 多出来的这次分配相对一次 diff 计算可以忽略。
        engine::diff::read_diff_with(&self.root, scope.to_string(), view)
    }

    fn stage(&self, paths: &[String]) -> Result<()> {
        // 空 paths 直接返回：`git add` 无 pathspec 会打印 "Nothing specified,
        // nothing added." 并把一条无意义的报错弹到界面上。
        if paths.is_empty() {
            return Ok(());
        }
        // 路径走 stdin（`run_git_paths`）：一次几百个路径拼进命令行会撞上 Windows 的长度上限。
        // 从文件读的路径不会被当成选项，`-dash.txt` 不会再报 `unknown switch`（实测 2026-09-12）。
        // `--literal-pathspecs` 不能省：不带它路径按 glob 匹配，暂存 `f[1].txt`
        // 会连带暂存 `f1.txt`。`f1.txt` 若是还留着冲突标记的冲突文件，就绕过了前端的
        // 确认、被标记为已解决（第 85 条，实测 2026-11-04）。
        engine::git_cli::run_git_paths(&self.root, &["--literal-pathspecs", "add"], paths)?;
        Ok(())
    }

    fn unstage(&self, paths: &[String]) -> Result<()> {
        // 空 paths 必须提前返回：`git reset HEAD` 不带 pathspec 会**清空整个
        // 暂存区并退出 0**（实测 2026-09-12），界面上看不出任何异常，用户以为
        // 什么都没发生，实际上一批暂存被悄悄撤了。与 discard 的空 pathspec 同类。
        if paths.is_empty() {
            return Ok(());
        }
        // 路径走 stdin，理由同 stage。`--literal-pathspecs`：撤 `f[1].txt` 不能把 `f1.txt`
        // 一起撤出暂存区。`HEAD` 之后的 `--` 由 `run_git_paths` 补：没有它，还没提交的仓库
        // 和根目录有 `HEAD` 文件的仓库里都会报 ambiguous argument
        engine::git_cli::run_git_paths(
            &self.root,
            &["--literal-pathspecs", "reset", "HEAD"],
            paths,
        )?;
        Ok(())
    }

    fn stage_block(&self, path: &str, block: &DiffHunk, seen: &Sides) -> Result<()> {
        engine::stage_block::stage(&self.root, path, block, seen)
    }

    fn unstage_block(&self, path: &str, block: &DiffHunk, seen: &Sides) -> Result<()> {
        engine::stage_block::unstage(&self.root, path, block, seen)
    }

    fn discard(&self, paths: &[String], staged: bool) -> Result<()> {
        engine::ops::discard(&self.root, paths, staged)
    }

    fn commit(&self, message: &str, amend: bool) -> Result<()> {
        // 未解决的冲突、操作进行中的 amend 在这里拦成中文报错；cherry-pick / revert 收尾时带上 --allow-empty
        let mut args = vec!["commit"];
        args.extend_from_slice(engine::repo::commit_extra_args(&self.root, amend)?);
        if amend {
            args.push("--amend");
        }
        args.extend_from_slice(&["-m", message]);
        engine::git_cli::run_git(&self.root, &args)?;
        Ok(())
    }

    fn create_branch(&self, name: &str, start_point: Option<&str>) -> Result<()> {
        // `--` 不能省，下面两个也一样：名字是用户填的，填成 `-D` 就成了
        // `git branch -D <起点>`，删掉起点那条分支还返回成功
        let mut args = vec!["branch", "--", name];
        if let Some(start) = start_point {
            args.push(start);
        }
        engine::git_cli::run_git(&self.root, &args)?;
        Ok(())
    }

    fn delete_branch(&self, name: &str) -> Result<()> {
        engine::git_cli::run_git(&self.root, &["branch", "-D", "--", name])?;
        Ok(())
    }

    fn rename_branch(&self, old: &str, new: &str) -> Result<()> {
        engine::git_cli::run_git(&self.root, &["branch", "-m", "--", old, new])?;
        Ok(())
    }

    fn checkout(&self, rev: &str) -> Result<()> {
        engine::repo::refuse_leaving_operation(&self.root)?;
        // `--` 不能省：分支刚在别处被删、又恰好有同名的文件或目录时，git 会把名字当路径，
        // 悄悄还原里面没提交的改动，还返回成功。
        // `--no-guess`：同样是刚被删的分支，远程上还有同名的，git 会照着它悄悄重建一条
        engine::git_cli::run_git(&self.root, &["checkout", "--no-guess", rev, "--"])?;
        Ok(())
    }

    fn list_stashes(&self) -> Result<Vec<StashEntry>> {
        engine::stash::list(&self.root)
    }

    fn stash_push(&self, message: Option<&str>, include_untracked: bool) -> Result<()> {
        engine::repo::refuse_stash_during_operation(&self.root)?;
        engine::stash::push(&self.root, message, include_untracked)
    }

    fn stash_apply(&self, index: usize) -> Result<()> {
        engine::stash::apply(&self.root, index)
    }

    fn stash_pop(&self, index: usize) -> Result<()> {
        engine::stash::pop(&self.root, index)
    }

    fn stash_drop(&self, index: usize, oid: &str) -> Result<()> {
        engine::stash::drop_entry(&self.root, index, oid)
    }

    fn stash_store(&self, oid: &str, message: &str) -> Result<()> {
        engine::stash::store(&self.root, oid, message)
    }
}
