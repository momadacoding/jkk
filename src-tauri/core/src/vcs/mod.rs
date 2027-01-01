//! 版本控制后端抽象。
//!
//! 一个后端**绑定到一个工作目录**，而不是每个方法都收一个 path。
//! 这是为 Phase 1 的 SVN 后端准备的：它要持有白名单、svnUrl、基线分支名
//! 这些每仓库状态（来自 `.git/mygitclient.json`），按 path 传参会让每个方法
//! 都重复读盘解析一次配置。
//!
//! Phase 0 只有 GitBackend 一个实现，方法体一律委托给 `engine::*`——
//! 这一期的目的是把接缝切出来，不是改行为。

pub mod git;
pub mod svn;

use crate::engine::diff::{DiffData, DiffHunk, DiffViewOptions, StatusData, StatusPatch};
use crate::engine::graph::GraphData;
use crate::engine::repo::RepoInfo;
use crate::engine::stage_block::Sides;
use crate::engine::stash::StashEntry;
use crate::error::Result;
use serde::Serialize;

/// 后端支持哪些功能。前端据此决定**不渲染**哪些入口。
///
/// 为什么需要它：Phase 0 只把 17 个方法切进了 `trait Vcs`，而
/// `checkout_remote_branch` / `create_tag` / `cherry_pick` / `save_patch` /
/// `fetch` / `pull` / `push` 以及整个 `engine/worktree_ops.rs`
/// **仍然直连 `run_git`**。一旦 `backend_for` 能返回非 git 后端，这些命令会对着
/// 同一个工作目录做 git 操作。接缝拦不住它们，只能靠「不给入口」。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// 这个仓库背后是哪种版本控制：`"git"` 或 `"svn"`。
    ///
    /// # 为什么要显式说，而不让前端从别的字段反推
    ///
    /// 前端需要知道「要不要发那几个 SVN 专属的 invoke」。靠
    /// 「所有 git 专属能力都是 false」反推在今天成立纯属巧合——将来某个普通 git
    /// 仓库恰好关掉全部可选能力（或者新增一个默认关闭的能力）时，它就会被当成
    /// SVN 仓库，于是每次刷新都发几个必然失败的 invoke。
    ///
    /// 取值只有这两个，用 `&'static str` 而不是 enum 是为了让 serde 直接给出
    /// 前端好判的字符串，不必再约定一层 tag 名。
    pub vcs: &'static str,
    pub worktrees: bool,
    pub tags: bool,
    pub remotes: bool,
    pub pull_requests: bool,
    pub cherry_pick: bool,
    pub patches: bool,
}

impl Capabilities {
    /// 普通 git 仓库：全都支持。
    pub fn all() -> Self {
        Self {
            vcs: "git",
            worktrees: true,
            tags: true,
            remotes: true,
            pull_requests: true,
            cherry_pick: true,
            patches: true,
        }
    }
}

/// 打开一个目录时的四种判定（spec §6.1）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RepoKind {
    /// 只有 `.git`：现有行为，零变化。
    Git,
    /// `.svn` + `.git` + 配置文件。
    SvnHybrid,
    /// 有 `.svn` 无 `.git`：引导走初始化向导（Phase 1b）。
    SvnUninitialized,
    /// `.svn` + `.git`，但没有配置文件：可能是别人留下的 `.git`，阻断。
    SvnSuspicious,
}

/// 判定目录类型。
///
/// **必须先查 `.svn`**：混合仓库两者都有，先查 `.git` 就会永远判成普通 git 仓库
/// （spec §6.1）。
///
/// `.git` 用 `exists()` 而不是 `is_dir()`：git worktree 里它是一个**文件**。
pub fn detect_repo_kind(path: &str) -> RepoKind {
    let root = std::path::Path::new(path);
    let has_svn = root.join(".svn").is_dir();
    let has_git = root.join(".git").exists();
    if !has_svn {
        return RepoKind::Git;
    }
    if !has_git {
        return RepoKind::SvnUninitialized;
    }
    if crate::engine::svn_config::config_path(path).is_file() {
        RepoKind::SvnHybrid
    } else {
        RepoKind::SvnSuspicious
    }
}

/// 绑定到某个工作目录的版本控制后端。
///
/// `Send + Sync` 是给 Phase 2 的仓库级操作锁准备的：那个注册表要跨线程持有
/// 后端实例。现在不加，到时候就是一次涉及所有实现的破坏性改动。
pub trait Vcs: Send + Sync {
    /// 本后端支持哪些功能。见 [`Capabilities`]。
    fn capabilities(&self) -> Capabilities;

    /// 读取仓库基本信息（HEAD 名与 oid）。
    fn open(&self) -> Result<RepoInfo>;

    /// 读取提交图。
    fn graph(&self) -> Result<GraphData>;

    /// 读取工作区状态（已暂存 / 未暂存）。
    fn status(&self) -> Result<StatusData>;

    /// 只重读这几个路径的工作区状态，外加整份已暂存（Stage / Unstage 之后用）。
    /// 空 paths 不读工作区，见 [`crate::engine::diff::read_status_paths`]。
    fn status_paths(&self, paths: &[String]) -> Result<StatusPatch>;

    /// 读取指定 scope 的 diff。scope 的取值形式由各后端自行解释。
    /// `view` 是 diff 面板的上下文行数 / 忽略空白，见 [`DiffViewOptions`]。
    fn diff(&self, scope: &str, view: &DiffViewOptions) -> Result<DiffData>;

    /// 把指定路径加入暂存区。
    ///
    /// 契约见 [`Vcs::discard`] 的空 paths 说明，同样适用。
    fn stage(&self, paths: &[String]) -> Result<()>;

    /// 把指定路径移出暂存区。
    ///
    /// 契约见 [`Vcs::discard`] 的空 paths 说明，同样适用。git 实现上这条尤其
    /// 要紧：`git reset HEAD` 不带 pathspec 会清空整个暂存区且退出 0。
    fn unstage(&self, paths: &[String]) -> Result<()>;

    /// 只把文件里的一块加入暂存区。`block` 是界面正显示的那一块，`seen` 是读它之前两侧的内容，见 [`crate::engine::stage_block`]。
    fn stage_block(&self, path: &str, block: &DiffHunk, seen: &Sides) -> Result<()>;

    /// 只把文件里的一块移出暂存区。
    fn unstage_block(&self, path: &str, block: &DiffHunk, seen: &Sides) -> Result<()>;

    /// 丢弃指定路径的改动。`staged` 决定回退到暂存区还是 HEAD。
    ///
    /// # 空 paths 契约
    ///
    /// **接收路径列表的每个方法，空列表都必须是 no-op**，绝不能退化成「全部」。
    /// 这条对 `stage` / `unstage` / `discard` 一体适用。
    ///
    /// 理由是各命令行工具在这里的默认语义都危险且不一致：`git reset HEAD` 无
    /// pathspec 清空整个暂存区并退出 0；`git checkout --` 无 pathspec 会覆盖整个
    /// 工作区；Phase 3 的 `svn commit` 无 target 会提交整个工作副本且**不可撤销**。
    /// 本项目已因空 pathspec 出过一次误伤整个仓库的事故（`AGENTS.md` §6.2）。
    ///
    /// 各实现在**进入命令行之前**挡住空列表，不要指望下游工具报错。
    ///
    /// # 部分失败契约
    ///
    /// discard 天然分成若干不可回滚的阶段（git 实现里是「恢复内容 → 移出暂存区并
    /// 删除 → 删未跟踪文件」）。**没有任何一步能撤销**：抹掉的工作区内容没有副本。
    /// 因此实现必须做到两件事：
    ///
    /// 1. **按可逆性从高到低排列阶段，任一步失败立刻停下**，不再执行后面更不可逆
    ///    的操作
    /// 2. 失败时返回 `discard_partial`，消息里说清**已完成 / 可能已部分处理 /
    ///    未处理**三类路径。只把底层工具的 stderr 抛上去是不够的——用户看不出仓库
    ///    停在哪，会以为什么都没发生
    ///
    /// 同理，用于分类的探测命令失败时**不得降级成空集**。空集会直接改变分类结果，
    /// 把「应当恢复」的文件送进「删除」桶。唯一的例外是能被正向确认的合法情形
    /// （git 侧是「仓库还没有任何提交」），其余一律抛出。
    fn discard(&self, paths: &[String], staged: bool) -> Result<()>;

    /// 提交暂存区内容。
    fn commit(&self, message: &str, amend: bool) -> Result<()>;

    /// 新建分支。`start_point` 为 None 时从当前 HEAD 开。
    fn create_branch(&self, name: &str, start_point: Option<&str>) -> Result<()>;

    /// 删除本地分支。
    fn delete_branch(&self, name: &str) -> Result<()>;

    /// 重命名本地分支。
    fn rename_branch(&self, old: &str, new: &str) -> Result<()>;

    /// 切到指定 revision。
    fn checkout(&self, rev: &str) -> Result<()>;

    /// 列出所有 stash，最新的在前。
    fn list_stashes(&self) -> Result<Vec<StashEntry>>;

    /// 把当前改动压进 stash。
    fn stash_push(&self, message: Option<&str>, include_untracked: bool) -> Result<()>;

    /// 应用第 index 条 stash，保留该条目。
    fn stash_apply(&self, index: usize) -> Result<()>;

    /// 应用第 index 条 stash 并删除它。
    fn stash_pop(&self, index: usize) -> Result<()>;

    /// 删除第 index 条 stash，不应用。那个位置上已经不是 `oid` 时拒绝。
    fn stash_drop(&self, index: usize, oid: &str) -> Result<()>;

    /// 把删掉的 stash（按提交 oid）放回列表最上面，说明用 `message`。
    fn stash_store(&self, oid: &str, message: &str) -> Result<()>;
}

/// 为某个工作目录挑一个后端。
///
/// # ⚠️ 这里有一处**有意为之**的行为变化
///
/// Phase 0 的注释写着「不要在这里加 `.svn` 判断——现在加会改变『一个同时有
/// `.svn` 和 `.git` 的目录』的现有行为」。Phase 1 正是它说的「连同配置文件识别
/// 一起加」的时机，所以那条约束在这里解除。代价是：一个今天能当普通 git 仓库
/// 打开的 `.svn` + `.git` 目录，从此会被 `svn_unconfigured_git` 挡住。
/// spec §6.1 明确要这个结果——那个 `.git` 的来历不明，猜错的后果是拿另一个人的
/// 基线去覆盖工作副本。
pub fn backend_for(path: &str) -> Result<Box<dyn Vcs>> {
    match detect_repo_kind(path) {
        RepoKind::Git => Ok(Box::new(git::GitBackend::new(path))),
        RepoKind::SvnHybrid => Ok(Box::new(svn::SvnGitBackend::open(path)?)),
        // 这两种都不是「能工作的仓库」，但原因不同，错误码必须分开——
        // 前端据此给出的引导完全相反（去初始化 vs 去查那个 .git 哪来的）。
        RepoKind::SvnUninitialized => Err(crate::error::GitError::new(
            "svn_not_initialized",
            format!("{path} 是一个 SVN 工作副本，但还没有初始化为混合仓库"),
        )),
        RepoKind::SvnSuspicious => Err(crate::error::GitError::new(
            "svn_unconfigured_git",
            format!(
                "{path} 同时有 .svn 和 .git，但没有 .git/mygitclient.json。\
                 这个 .git 可能是别人留下的——请确认之后再初始化，不要直接使用"
            ),
        )),
    }
}

/// git 专属命令的后端守卫：这个仓库的后端不声明 `feature` 时拒绝（第 69 条）。
///
/// `checkout_remote_branch`、`create_tag`、`cherry_pick`、`fetch`、`create_worktree` 这些命令
/// 不走 `trait Vcs`，直连 `run_git`。原来只靠前端按 `capabilities` 把入口藏起来，
/// 已经漏过两次（删除分支对话框在 SVN 模式下调到了 `delete_worktree` /
/// `delete_remote_branch`）。所以每个这样的命令入口第一行调它，判据就是前端用的那份
/// `capabilities()`，两边不会各说各话。
///
/// 普通 git 仓库的后端声明全部能力，行为不变；还没初始化 / 来历不明的 SVN 目录由
/// `backend_for` 照常报各自的错误码，与走 trait 的命令一致。
///
/// `what` 是给用户看的功能名，如「worktree」「tag」。
pub fn require_capability(
    path: &str,
    what: &str,
    feature: fn(&Capabilities) -> bool,
) -> Result<()> {
    let caps = backend_for(path)?.capabilities();
    if feature(&caps) {
        return Ok(());
    }
    Err(crate::error::GitError::new(
        "svn_not_supported",
        format!("SVN 混合仓库不支持 {what}。这个功能只在普通 git 仓库里可用。"),
    ))
}
