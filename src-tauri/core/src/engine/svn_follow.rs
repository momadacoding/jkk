//! 跟进外部提交（分析 §6.5、§6.11.1、§6.11.3；计划 Task 10；日志「偏离计划」的发布顺序）。
//!
//! 用户在 TortoiseSVN 里只提交、不更新，或者只更新某个子目录之后，把基线推进到各文件的真实
//! revision，把分支重放上去，暂存区拼回来。**journal 存续期间不写磁盘，全程不发 SVN 写命令。**
//!
//! 例外有两个：
//!
//! - 冲突兜底 [`manual_follow`]：它走 stash + rebase，会写磁盘，只由用户显式发起；
//! - 发布完成、journal 删掉之后，还拿着同步锁时放回 Local-Only 补丁（[`with_restore`]；计划
//!   `2026-11-12-auto-restore-local-only.md`）。崩溃恢复只看 journal，这一步落在它外面：崩在
//!   放回中途，看到的是一次已经做完的跟进加上「本地改动」里缺补丁的文件，横幅的待放回清单兜底。
//!
//! # 两段
//!
//! ```text
//! 准备（不拿锁，只建对象，不动任何 ref）
//!   预检 → F1 录新基线（含联网体检）→ F2 重放当前分支 → 其他分支 → F3 泄漏
//! 发布（持同步锁，只有几次 ref 与索引写入）
//!   F4 写 journal、锁内复核
//!   F5 CAS svn/base → prepare_index → 核对 HEAD → CAS 当前分支 → 再核对 HEAD
//!      → rename 换入索引 → CAS 其他分支
//!   F6 删快照、修剪钉住的 ref、删 journal
//! ```
//!
//! 联网和重放放在锁外：同步锁拿着的时候用户在 jkk 里的暂存、提交都会被挡回来，而准备阶段只建
//! 对象，什么都没动，失败了什么都不用恢复。这也是 [`FollowOutcome::Refused`] 的含义：**一个
//! ref 都没动**。动过之后的失败走 `Err`，文案说明此刻的状态。
//!
//! # 为什么分支先于索引
//!
//! 原设计是「基线 → 换索引 → 移分支」，日志「偏离计划」改成了现在的顺序。拼好的索引留在
//! `.git/index.lock` 里，从拼索引到 rename 一直持锁，外部 `git add` / `commit` 进不来（W23），
//! 「分支已移、索引是旧的」的窗口对外部 git 不存在。而分支 CAS 失败时什么都还没动，删锁即可。
//!
//! 唯一绕得过 index.lock 的是 `checkout -b` / `symbolic-ref`（W23），所以 HEAD 前后各核对一次。
//! `checkout -b` 落在 CAS 之后时新分支建在 NEW_TIP 上：拼好的索引正好对得上它，往前走；这时把
//! 分支移回去反而造出反向暂存（Review 2 第 3 条）。只有 HEAD 真的不在 NEW_TIP 上才回滚。
//!
//! # 崩溃恢复
//!
//! 每一步之前把步骤写进 journal（[`FollowStep`]）。恢复时的不变量：**绝不留下「分支已移、索引是
//! 旧的、index.lock 不在」**（Review Focus 5）：外部工具这时提交，就是一个真实的回退 commit。
//!
//! - 走到 [`FollowStep::PrepareIndex`] 为止：只有基线可能动过，这是一致状态。journal 记过
//!   [`FollowSteps::lock_created`] 时残留的 index.lock 是我们的半成品，只能删；没记过就是别人的，
//!   不碰，报 `svn_index_busy`。清掉记录重新跟进，基线已经发布的话走「分支跟进」入口
//! - [`FollowStep::MoveBranch`] / [`FollowStep::SwapIndex`]：index.lock 的内容与 journal 记的
//!   blob 对得上，就是拼好的那一份，往前补做；对不上就看索引内容是不是拼好的那份，判断 rename
//!   发生过没有：发生过往前走，没发生过把分支移回去再重新跟进。HEAD 已经被 `checkout -b` 带到
//!   NEW_TIP 上时移不回去，只能往前，拼好的索引没了就照 OLD → NEW_TIP 重拼一份
//! - [`FollowStep::MoveOthers`]：每条分支都是 CAS，补做是幂等的
//!
//! 恢复没有「放弃」这条路（C1a 没有这个入口），所以任何分支都必须能走到删掉 journal：卡住的
//! journal 会挡死更新与交付。
//!
//! # 写操作的路径
//!
//! 本模块全程持锁或者不写，不走 `trait Vcs`（理由同 `svn_sync_in` 模块头）。watcher 由命令层
//! 用 `with_watch_suspended` 包住。

use crate::engine::git_cli::{run_git, run_git_bytes, run_git_code, run_git_stdin};
use crate::engine::git_read::{self, LineStat};
use crate::engine::repo::RepoInfo;
use crate::engine::svn_baseline::{
    create_baseline_commit_with, git_dir, move_baseline_ref, IndexEdit, TempIndex,
};
use crate::engine::svn_basemap::{read_base_map, BaseMap};
use crate::engine::svn_changelist;
use crate::engine::svn_cli::{bypass_scan_cache, with_scan_cache};
use crate::engine::svn_config::{read_config, SvnConfig, BASELINE_BRANCH};
use crate::engine::svn_follow_disk::{
    check_disk, supersede_safe, touched_paths, DiskCheck, SupersedeBlobs, SupersedeCheck,
    SupersedeEntries,
};
use crate::engine::svn_follow_index::{
    judge_staging, prepare_index, prepare_index_with, rename_lock_into_index, ComposeReport,
    PathFacts, PreparedIndex,
};
use crate::engine::svn_follow_mark::{
    my_svn_user, read_mark, renew_mark_after_follow, FollowMark, Landed,
};
use crate::engine::svn_follow_superseded::{self, Superseded};
use crate::engine::svn_group_record::{
    now_ms as group_now_ms, prune_records as prune_group_records,
    read_records as read_group_records,
};
use crate::engine::svn_health::Health;
use crate::engine::svn_include_check::normalize_roots;
use crate::engine::svn_init::{confirm_tombstones, record_mixed_for_follow, Recorded};
use crate::engine::svn_journal::{self, BranchMove, Flow, FollowStep, FollowSteps, Journal, Phase};
use crate::engine::svn_leak::{drop_cancelled, local_only_leaks, HunkLeak, Leak};
use crate::engine::svn_lock;
use crate::engine::svn_log::changed_only_by_others;
use crate::engine::svn_nodes::{compute_map, read_node_status, NodeStatus};
use crate::engine::svn_preflight::run_preflight_with;
use crate::engine::svn_replay::{
    all_committed, commit_without, commits_between, entries_at, no_resolved, replay_onto,
    ConflictStage, ReplayCodes, ReplayCommit, ReplayOpts, ReplayOutcome, Resolution,
};
use crate::engine::svn_restore_local_only::{
    local_only_commits, record_pending, restorable_paths, restore_locked, RestoreOutcome,
    RestoreSkip,
};
use crate::engine::svn_snapshot::SnapshotRule;
use crate::engine::svn_sync::{
    check_sync_with_nodes, judge_nodes, read_baseline_map, tree_files, ExternalChange, SyncStatus,
    SyncVerdict,
};
use crate::engine::svn_sync_check::{
    assert_linear, check_git_idle, current_branch, list_paths, rev_parse,
};
use crate::engine::svn_sync_in::{
    from_baseline_ready, is_ancestor, need, new_opid, no_unfinished, SyncInOutcome,
};
use crate::engine::svn_sync_stash::stash_wip;
use crate::engine::svn_util::{now_secs, short};
use crate::engine::svn_wc::enumerate_wcs;
use crate::engine::tsvn_hooks::{quick_health, HookHealth};
use crate::engine::tsvn_inbox::{
    prune_inbox, read_evidence, CommitEvidence, HookEvidence, WarnedHunk,
};
use crate::error::{GitError, Result};
use crate::vcs::{detect_repo_kind, RepoKind};
use git2::{BranchType, Repository};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// 重放给跟进的错误码。`too_old` 是兜底：预检已经挡在 F1 之前。
const FOLLOW_CODES: ReplayCodes = ReplayCodes {
    conflict: "svn_follow_conflict",
    too_old: "svn_follow_git_too_old",
    too_old_message: "跟进需要 git ≥ 2.43，请升级 git。",
    failed: "svn_follow_replay_failed",
};

/// 跟进要的最低 git：`merge-file --object-id` 要 2.43（比 `merge-tree --merge-base` 的 2.40
/// 新，日志 D9）。必须在 F1 之前报：`prepare_index` 走到这里时基线已经发布了。
const MIN_GIT: (u32, u32) = (2, 43);

/// 准备期间状态变了，回到 F1 重来的总次数（分析 §6.5 F4：最多重来一次）。
const MAX_ATTEMPTS: usize = 2;

/// 钉住旧索引的 ref 保留多少【待决 D3】。
const KEEP_PINS: usize = 20;

/// 基线 commit 说明里列多少个 revision、点名多少人。说明要给人看，映射才是记账。
const SUMMARY_REVISIONS: usize = 10;
const SUMMARY_NAMES: usize = 5;

/// 索引内容的指纹用的命令：只含模式、OID、stage、路径，stat 不进来。
const LS_STAGE: &[&str] = &["ls-files", "--stage", "-z"];

/// `svn_follow` / `svn_follow_continue` 的结局。
///
/// `report` 装箱：它比另两个变体大得多（clippy `large_enum_variant`），序列化时看不出来。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FollowOutcome {
    Done {
        report: Box<FollowReport>,
    },
    /// 当前分支重放冲突，要人来判断，由用户发起 [`manual_follow`]。基线已发布，分支与索引没动。
    NeedsManual {
        /// 冲突的原 commit。`stale_disk` 时是当前 HEAD。
        at: String,
        /// 冲突的文件；`stale_disk` 时是磁盘上还是旧分支内容的文件。
        files: Vec<String>,
        baseline_published: bool,
        /// F3：分支没有重放，但 Local-Only 补丁可能已经被带上了服务器，用户要在动手之前知道。
        leaks: Vec<Leak>,
        /// 同上，但用户在 TortoiseSVN 提交框里看过警告、仍然提交了，见 [`FollowReport::acknowledged_leaks`]。
        acknowledged_leaks: Vec<Leak>,
        /// 重放没冲突，但分支落后、磁盘上还是旧 HEAD 的内容（见 [`stale_disk_paths`]）：对象层跟进
        /// 只移 HEAD，「本地改动」会变成把 SVN 的内容改回去（Review 3 第 2 条）。
        stale_disk: bool,
        /// 手动跟进时会直接采用新基线版本的快照内容（事故分析 6.10，独立 review 第 2 条）：在用户点
        /// 「手动跟进」之前告诉他，有意停住的旧版本会被换掉。
        snapshot: PathsByCommit,
        /// 每个冲突文件的上下文（事故分析 6.5）：SVN 上是谁、在哪个 revision 改的，冲突那几行的预览。
        /// 与 `files` 同序；`stale_disk` 时为空。
        details: Vec<ConflictDetail>,
        /// 新基线（`svn/base`）：冲突框里「对比」的左边，SVN 的新版本。
        base: String,
        /// 每个冲突文件都能直接用磁盘内容，带着替换试重放整条分支也没有别的冲突：冲突框显示
        /// 「用磁盘上的内容跟进」（设计 2026-11-25-follow-resolve-with-disk）。
        disk_ready: bool,
        /// `at`、`details` 的 `commit`、`snapshot` 里出现的 commit → 提交说明，同
        /// [`FollowReport::commit_subjects`]。
        commit_subjects: BTreeMap<String, String>,
    },
    /// 什么都没动：前置条件不满足，或者准备阶段失败。
    Refused {
        code: String,
        message: String,
    },
}

/// [`FollowReport::drift_range`]：两个提交的 OID。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriftRange {
    /// 新基线提交：SVN 的版本。
    pub from: String,
    /// 重放后的分支 tip：分支的版本。
    pub to: String,
}

/// 跟进做了什么（分析 §6.10、§6.12 的通知内容）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowReport {
    pub new_floor: u64,
    /// 这次录的基线经过了服务器体检。断网时是 `false`：基线照样发布，但要告诉用户。
    pub verified: bool,
    pub changes: Vec<ExternalChange>,
    /// 外部删除的文件。没有 revision 与作者（status 里已经没有它们了），不进 `changes`。
    pub removed: Vec<String>,
    /// 变空丢弃的原 commit（「已全部提交」捷径收掉的也在内）。
    pub dropped: Vec<String>,
    /// (原 commit, 换成 SVN 版本的路径)：F2 ①，我自己提交到 SVN 的。
    pub rewritten: Vec<(String, Vec<String>)>,
    /// (原 commit, 换成 SVN 版本的路径)：内容与比分支基线更新的某个基线逐字节相同，是快照进来的
    /// SVN 内容（事故分析 6.10，[`SnapshotRule`]）。与 `rewritten` 不重复。
    #[serde(default)]
    pub snapshot: Vec<(String, Vec<String>)>,
    /// (原 commit, 路径)：F2 ① 本来要换成 SVN 版本，但 commit 里有改动不在 SVN 版本里（比如
    /// TortoiseSVN 只提交了一部分），或者更早的 commit 在这条路径上已经照常重放，或者核对出错，照常
    /// 重放了（计划 2026-11-27 Task 2）。只列当前分支的；6.10 快照规则换掉的、重放后丢弃的、按组
    /// 提交时用户自己没选的都不在内。
    #[serde(default)]
    pub not_rewritten: Vec<(String, Vec<String>)>,
    /// 重放后与磁盘对不上的文件：磁盘是 SVN 的版本（= 新基线），分支 tip 却是别的内容，或者把 SVN
    /// 已删的文件带了回来。多半是重放干净却合错了（W14；PR 119 遗留）。只告警，不拦。
    #[serde(default)]
    pub drift: Vec<String>,
    /// `drift` 里每个文件分支相对磁盘（= 新基线）的增删行数：`added` 是分支多出来的行，`removed`
    /// 是分支少了的行（计划 `2026-11-16-follow-report-usability.md` 的 B）。算不出来时为空，前端
    /// 照原样只列文件名。
    #[serde(default)]
    pub drift_lines: BTreeMap<String, LineStat>,
    /// `drift` 比的那两个提交：新基线（对不上的文件在它里面就是磁盘上的 SVN 版本）与重放后的分支 tip。
    /// 报告里点「对比」时，用外部对比工具打开这两个提交里的同一个文件。行数说不清差在哪，要看就看 diff。
    /// 没有 drift 时为 `None`。
    #[serde(default)]
    pub drift_range: Option<DriftRange>,
    /// `drift` 里分支比磁盘多出来的只有 Local-Only 改动、磁盘就是 SVN 版本的文件：可以用
    /// 「放回 Local-Only 补丁」写回磁盘（使用报告 9.1，[`crate::engine::svn_restore_local_only`]）。
    /// 跟进本身不写；点按钮时每条条件现场重验。
    #[serde(default)]
    pub restorable: Vec<String>,
    /// 跟进完成后自动放回的结果（[`with_restore`]）。`restorable` 为空、或者跟进没走到完成时为
    /// `None`。`restorable` 里没放回的文件都在 `skipped` 里，写着原因，也进了待放回清单。
    #[serde(default)]
    pub restore: Option<RestoreOutcome>,
    /// 分支上保留下来的 commit 改过、SVN 侧也有新内容的文件（分析 §6.12 条件 11），逐个标出重放
    /// 结果与磁盘是否逐字节相同。核对出错时为空（自动跟进因此不做，见 [`auto_blocker`]）。
    #[serde(default)]
    pub overlap: Vec<OverlapFile>,
    /// 部分自动跟进时留在旧基线上的文件（计划 `2026-11-13-partial-auto-follow.md`）：内容与
    /// revision 都还是旧基线的，下一次检测照旧报「SVN 侧有新内容」。整次跟进时为空。
    #[serde(default)]
    pub held_back: Vec<HeldBack>,
    pub stage: ComposeReport,
    /// 移动过的其他分支。当前分支不在内。
    pub moved_branches: Vec<String>,
    /// (分支, 原因)：不移动，分支列表标「落后基线」。
    pub behind_branches: Vec<(String, String)>,
    /// 用户不知情（或认不出知情）的泄漏。非空时自动跟进不做（[`auto_blocker`] 条件 8）。
    pub leaks: Vec<Leak>,
    /// 用户在 TortoiseSVN 提交框里看过 Check-commit 的警告、点 Proceed anyway 提交了的泄漏 hunk
    /// （设计 `2026-11-16-tsvn-acknowledged-leaks.md`）。只留档，不拦自动跟进、不留在旧基线。同一个
    /// 文件里没对上的 hunk 仍在 `leaks`。钩子不健康时不读事件，这里总是空的。
    #[serde(default)]
    pub acknowledged_leaks: Vec<Leak>,
    /// (原 commit, 冲突时直接采用了磁盘内容的路径)：用户在冲突框里点了「用磁盘上的内容跟进」
    /// （设计 2026-11-25-follow-resolve-with-disk）。这些文件在提交里就是磁盘上的样子。
    #[serde(default)]
    pub disk_resolved: Vec<(String, Vec<String>)>,
    /// 逐个重放冲突后，按两端判定认出「分支上的净改动已经全部在 SVN 上」的文件（档 1，设计
    /// `2026-12-14-follow-two-end-design.md`）。改过它们的提交已在 `rewritten` 里换成 SVN 版本，这里
    /// 单独列出，报告里说明它们是怎么认出来的。含其他分支的，按路径去重、排序。
    #[serde(default)]
    pub two_end: Vec<String>,
    /// 上面 `dropped` / `rewritten` / `snapshot` / `not_rewritten` / `disk_resolved` 里出现的 commit →
    /// 提交说明（`%s`），报告里在 hash 旁边写出是哪个提交（计划 2026-12-02-follow-speedup-2.md §3.3）。
    /// 说明为空的不列。旧 journal 里没有这个字段，前端照旧只显示 hash。
    #[serde(default)]
    pub commit_subjects: BTreeMap<String, String>,
    /// 钉着换入之前的原始索引与暂存 blob 的 ref。没拼过索引时（只发布了基线）是 `None`。
    #[serde(default)]
    pub pinned_ref: Option<String>,
    /// 判定依据（C1h）：钩子健康时按本机事件，否则按作者 + 失焦快照。
    #[serde(default)]
    pub evidence: Evidence,
    /// 收件箱清理的截点（unix 毫秒）：读收件箱与准备开始两个时刻里早的那个（部分跟进取第一遍开始的
    /// 时刻）。跟进完成后，不晚于它的事件都已反映在新基线里，可以清掉；碰到 `held_back` 的除外。
    /// 不按钩子判定时为 `None`，收件箱不动。
    #[serde(default)]
    pub evidence_cutoff_ms: Option<i64>,
}

/// 条件 11 的一个重叠文件（2026-11-11 使用报告第 2 节，方案 B）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlapFile {
    pub path: String,
    /// 改过它、重放后仍保留的 commit：`短 hash 提交说明`，按提交顺序从新到旧。
    pub commits: Vec<String>,
    /// 重放后的 tip 与磁盘逐字节相同（磁盘按 `git add` 的过滤规则算；两边都没有这个文件也算）。
    pub matches_disk: bool,
}

/// 部分自动跟进留在旧基线上的一个文件。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldBack {
    pub path: String,
    /// 为什么没跟：就是整次跟进时拦下它的那条原因。
    pub reason: String,
}

/// 跟进判定「暂存是不是中间版本」的依据（C1h；分析 §6.13.3）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    /// TortoiseSVN 钩子写的本机事件。
    Hooks,
    /// 作者 + 失焦快照（C1a）。钩子没注册或失效时用它。
    #[default]
    Heuristic,
}

/// 外部 git 的版本够不够。解析不了按不够：宁可让用户看一眼版本，也不要发布到一半才失败。
/// 解析与全局那道检查共用 `git_cli::parse_git_version`，两边对同一段输出不会得出不同结论。
pub fn git_version_ok(text: &str) -> bool {
    crate::engine::git_cli::parse_git_version(text).is_some_and(|v| (v.0, v.1) >= MIN_GIT)
}

/// 跟进一次：判定为 ExternallyAdvanced 时走 F1–F6，InSync 而分支落后时走「分支跟进」入口。
///
/// 当前分支重放冲突时顺便探测磁盘上的内容能不能直接用，结果在 `NeedsManual` 的 `disk_ready` 与
/// 每个文件的 `details[].disk` 里，什么都不替换（设计 2026-11-25-follow-resolve-with-disk）。
pub fn follow(repo: &str, opid: &str) -> Result<FollowOutcome> {
    // 不算带回的判定：调用方（续跟 `resume_follow`、测试）用不上，锁内白读一遍基线树和落后清单
    Ok(follow_carrying(repo, opid, DiskUse::Probe, false)?.0)
}

/// 同 [`follow`]，另外带回发布之后的判定（[`SyncAfterFollow`]）。基线发布了（完成、或当前分支冲突）
/// 且有 R3c 读过的节点时才有。
pub fn follow_with_sync(
    repo: &str,
    opid: &str,
) -> Result<(FollowOutcome, Option<SyncAfterFollow>)> {
    follow_carrying(repo, opid, DiskUse::Probe, true)
}

/// 冲突框里的「用磁盘上的内容跟进」（设计 2026-11-25-follow-resolve-with-disk）：冲突文件的重放
/// 结果直接换成磁盘内容，然后照常发布。**不写工作区**，只动 ref 与索引，与 [`follow`] 相同。
///
/// `files` 是冲突框里列过的文件，`base` 是冲突框给人对比时用的新基线。按此刻的磁盘重跑全部检查；
/// 不能用、要替换的文件不在 `files` 里、或者新基线已经不是 `base`（点击之前 SVN 又前进了，用户对比
/// 时看的左边是旧的），什么都不替换，返回新的 `NeedsManual` 让冲突框重画（设计 §11 第 6 条）。
///
/// `same_as_svn` 是冲突框里标成「磁盘上就是 SVN 的新版本」的文件（[`DiskVerdict::SameAsSvn`]）；此刻
/// 重探的结论与它不一致时同样重画冲突框（见 [`DiskUse::Apply`]）。
///
/// 与 [`follow_with_sync`] 一样带回发布之后的判定：完成之后横幅照样不用再扫一遍 `svn status`。
pub fn follow_with_disk(
    repo: &str,
    opid: &str,
    files: &[String],
    base: &str,
    same_as_svn: &[String],
) -> Result<(FollowOutcome, Option<SyncAfterFollow>)> {
    let confirmed: BTreeSet<String> = files.iter().cloned().collect();
    let same: BTreeSet<String> = same_as_svn.iter().cloned().collect();
    follow_carrying(
        repo,
        opid,
        DiskUse::Apply {
            files: &confirmed,
            base,
            same: &same,
        },
        true,
    )
}

/// [`follow`]、[`follow_with_sync`] 与 [`follow_with_disk`] 的本体。`carry` 为假时不算判定。
fn follow_carrying(
    repo: &str,
    opid: &str,
    disk: DiskUse,
    carry: bool,
) -> Result<(FollowOutcome, Option<SyncAfterFollow>)> {
    for _ in 0..MAX_ATTEMPTS {
        // 准备阶段里同一条 svn 扫描只跑一次（性能 P2）；发布前的复核在范围外，照常读最新的
        let plan = match with_scan_cache(|| prepare(repo, false, None, disk)) {
            Ok(p) => p,
            Err(e) => return Ok((refused(e), None)),
        };
        fault::reach(fault::Point::Prepared, None);
        // 分支跟进入口上重放冲突：基线本来就在那里，没有要发布的东西
        if let (true, Target::Conflict(m)) = (plan.old_base == plan.new_base, &plan.target) {
            svn_follow_superseded::save(
                repo,
                &plan.branch,
                &plan.old_head,
                &plan.new_base,
                &m.superseded,
            );
            return Ok((needs_manual(m), None));
        }
        // 同步锁活到 publish 返回：冲突出口这种提前返回也在 Drop 里放掉
        let _lock = match svn_lock::acquire(repo, opid) {
            Ok(l) => l,
            Err(e) => return Ok((refused(e), None)),
        };
        match still_valid(repo, &plan) {
            Ok(Recheck::Valid { nodes }) => {
                let auto = auto_restorable(&plan);
                let out = publish(repo, opid, plan)?;
                // 同步锁还拿着。判定放在放回补丁之后：放回写的是磁盘，判定要看磁盘上有哪些文件
                let out = match out {
                    FollowOutcome::Done { mut report } => {
                        with_restore(repo, &mut report, &auto, NOT_MINE);
                        FollowOutcome::Done { report }
                    }
                    other => other,
                };
                let sync = match &out {
                    FollowOutcome::Done { .. } | FollowOutcome::NeedsManual { .. } if carry => {
                        sync_after(repo, nodes.as_deref())
                    }
                    _ => None,
                };
                return Ok((out, sync));
            }
            Ok(Recheck::Changed) => continue,
            Err(e) => return Ok((refused(e), None)),
        }
    }
    Ok((
        FollowOutcome::Refused {
            code: "svn_follow_state_changed".to_string(),
            message: "准备跟进期间仓库一直在变（有别的工具在提交或切分支？）。这次什么都没动，\
                      等它们做完再点一次「跟进」。"
                .to_string(),
        },
        None,
    ))
}

/// 把崩溃留下的跟进走完，或者回到一致状态之后重新跟进。
pub fn resume_follow(repo: &str) -> Result<FollowOutcome> {
    let first = svn_journal::read(repo)?.ok_or_else(no_unfinished)?;
    if first.flow != Flow::Follow {
        return Err(crate::engine::svn_group_commit::unfinished_for(
            &first,
            wrong_flow(),
        ));
    }
    let next = {
        let _lock = svn_lock::acquire(repo, &first.opid)?;
        let mut j = svn_journal::read(repo)?.ok_or_else(no_unfinished)?;
        if j.opid != first.opid || j.flow != Flow::Follow {
            return Err(wrong_flow());
        }
        // 崩溃前那次的作者信息没有记进 journal，分不清哪些是我最后提交的：一个都不自动写，
        // 只记进待放回清单
        match resume_locked(repo, &mut j)? {
            Resumed::Finished(FollowOutcome::Done { mut report }) => {
                with_restore(repo, &mut report, &[], RESUMED);
                Resumed::Finished(FollowOutcome::Done { report })
            }
            other => other,
        }
    };
    match next {
        Resumed::Finished(o) => Ok(o),
        // follow 自己要拿同步锁，上面那把已经放了
        Resumed::Again => follow(repo, &new_opid()),
    }
}

// —— 自动跟进（分析 §6.12；计划 2026-11-06-svn-auto-follow） ——

/// `svn_follow_auto` 的结局。只有两种：做完了，或者**一个 ref 都没动**、留给横幅上的「跟进」。
///
/// 没有 `NeedsManual`：冲突要人判断（条件 7），自动跟进连基线都不发布。动过 ref 之后的失败与
/// [`follow`] 一样走 `Err`。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AutoFollowOutcome {
    Done {
        report: Box<FollowReport>,
    },
    /// 没自动跟进。`code` 区分是哪一条条件，`message` 直接给横幅，说清为什么、点「跟进」会怎样。
    Skipped {
        code: String,
        message: String,
        /// 被重放冲突拦下（条件 7）时的冲突文件。`message` 是给托盘提示的一整句；横幅按这里把冲突
        /// 文件单独列成一组，不然它们只是新内容列表上方的一行灰字（2026-11-19 使用报告问题 1）。
        #[serde(skip_serializing_if = "Option::is_none")]
        conflict: Option<AutoConflict>,
    },
}

/// 自动跟进被重放冲突拦下时，横幅上那一组冲突文件。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoConflict {
    /// 全部冲突文件，与 `ManualNeeded::files` 同序。
    pub files: Vec<AutoConflictFile>,
    /// 当前分支停在更早的基线上：冲突的文件可能不在这次的新内容里。
    pub lagging: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoConflictFile {
    pub path: String,
    /// SVN 上最后改它的 revision。读不到时没有。
    pub rev: Option<u64>,
    pub author: Option<String>,
    /// SVN 上已经删掉了。
    pub svn_removed: bool,
    /// 本机钩子事件里我提交过这个文件的最新 revision（钩子不健康、没有这样的事件时没有）。`rev` 是同事时
    /// 冲突也可能来自这次提交，横幅要点出来（2026-11-30 使用报告：横幅只写了 r40208 的同事）。
    pub mine_rev: Option<u64>,
}

/// 不自动跟进的原因，外加条件 7 的冲突文件（[`AutoFollowOutcome::Skipped`]）。
struct AutoSkip {
    err: GitError,
    conflict: Option<AutoConflict>,
}

impl From<GitError> for AutoSkip {
    fn from(err: GitError) -> Self {
        AutoSkip {
            err,
            conflict: None,
        }
    }
}

/// 判定写回 ExternallyAdvanced 之后由前端发起（设置里关掉时命令层直接返回 `Skipped`）。
///
/// 与 [`follow`] 走同一套准备与发布，多出分析 §6.12 的条件：
///
/// | # | 落点 |
/// |---|---|
/// | 1–4、10 | [`prepare`] 与 [`still_valid`] 的前置检查，原样拒绝 |
/// | 5 | 录制拒绝没确认成的删除（`HealthMap::Unconfirmed`），断网时由条件 6 挡住 |
/// | 6、7、8、11 | [`auto_blocker`]，在拿同步锁之前判 |
/// | 9 | 录制拒绝超过 `MAX_MAP_ENTRIES` 的映射 |
/// | 12 | [`publish_auto`]：先拼索引、看过决策再发布基线 |
/// | 13 | 没有撤销功能，恒真 |
pub fn follow_auto(repo: &str, opid: &str) -> Result<AutoFollowOutcome> {
    Ok(follow_auto_carrying(repo, opid, false)?.0)
}

/// 同 [`follow_auto`]，另外带回发布之后的判定（[`SyncAfterFollow`]）。只有跟进完成时才有：
/// 被拦下时一个 ref 都没动，前端的判定本来就是对的。
pub fn follow_auto_with_sync(
    repo: &str,
    opid: &str,
) -> Result<(AutoFollowOutcome, Option<SyncAfterFollow>)> {
    follow_auto_carrying(repo, opid, true)
}

/// [`follow_auto`] 与 [`follow_auto_with_sync`] 的本体。`carry` 为假时不算判定。
fn follow_auto_carrying(
    repo: &str,
    opid: &str,
    carry: bool,
) -> Result<(AutoFollowOutcome, Option<SyncAfterFollow>)> {
    for _ in 0..MAX_ATTEMPTS {
        // 两遍准备都在同一个扫描缓存里：第二遍不重扫白名单
        let plan = match with_scan_cache(|| prepare_auto(repo)) {
            Ok(p) => p,
            Err(e) => return Ok((skipped(e), None)),
        };
        fault::reach(fault::Point::Prepared, None);
        let _lock = match svn_lock::acquire(repo, opid) {
            Ok(l) => l,
            Err(e) => return Ok((skipped(e), None)),
        };
        match still_valid(repo, &plan) {
            Ok(Recheck::Valid { nodes }) => {
                let auto = auto_restorable(&plan);
                let out = publish_auto(repo, opid, plan)?;
                // 同步锁还拿着。判定放在放回补丁之后，理由同 `follow_with_sync`
                return Ok(match out {
                    AutoFollowOutcome::Done { mut report } => {
                        with_restore(repo, &mut report, &auto, NOT_MINE);
                        let sync = if carry {
                            sync_after(repo, nodes.as_deref())
                        } else {
                            None
                        };
                        (AutoFollowOutcome::Done { report }, sync)
                    }
                    other => (other, None),
                });
            }
            Ok(Recheck::Changed) => continue,
            Err(e) => return Ok((skipped(e), None)),
        }
    }
    Ok((
        skipped(GitError::new(
            "svn_follow_state_changed",
            "准备跟进期间仓库一直在变（有别的工具在提交或切分支？），这次没有自动跟进，什么都没动。",
        )),
        None,
    ))
}

fn skipped(e: impl Into<AutoSkip>) -> AutoFollowOutcome {
    let s = e.into();
    AutoFollowOutcome::Skipped {
        code: s.err.code,
        message: s.err.message,
        conflict: s.conflict,
    }
}

/// 自动跟进的准备：整次准备一遍，被 [`auto_blocker`] 拦下时试一次部分跟进（计划
/// `2026-11-13-partial-auto-follow.md`，使用报告 2026-11-12 第 5.5 节）。
///
/// 拦下的原因都能落到具体文件、这些文件都是外部修改（[`held_candidates`]）时，把它们留在旧基线上
/// 再准备一遍，复用第一遍录好的基线。留下的文件让 floor 变低时，第二遍要重新确认墓碑
/// （[`partial_record`] 里的 `confirm_tombstones`），会再体检一次、可能联网（2026-11-21 使用报告 §2.3
/// 现场 28 s）。第二遍还被拦就整次不做，返回**第一遍**的原因：它说的是用户看得懂的那个问题，第二遍的
/// 原因可能只是排除之后的连带结果。
///
/// 第二遍之前先判一次暂存区（[`staging_blocks_partial`]）：发布前拼索引一定会拦的，就不跑第二遍。
///
/// `Err` 就是不自动跟进的原因，一个 ref 都没动。
fn prepare_auto(repo: &str) -> std::result::Result<Plan, AutoSkip> {
    let plan = prepare(repo, true, None, DiskUse::Off)?;
    let Some(err) = auto_blocker(&plan) else {
        return Ok(plan);
    };
    let first = AutoSkip {
        conflict: (err.code == "svn_auto_follow_conflict")
            .then(|| auto_conflict(&plan))
            .flatten(),
        err,
    };
    let (Some(held), Some(rec)) = (held_candidates(repo, &plan), plan.rec.clone()) else {
        return Err(first);
    };
    if let Some(err) = staging_blocks_partial(repo, &plan, &held) {
        return Err(AutoSkip {
            err,
            conflict: None,
        });
    }
    let partial = Partial {
        rec,
        held,
        started_ms: plan.started_ms,
        old_head: plan.old_head.clone(),
        head_read_ms: plan.head_read_ms,
    };
    match prepare(repo, true, Some(&partial), DiskUse::Off) {
        Ok(p) if auto_blocker(&p).is_none() => Ok(p),
        Ok(_) => Err(first),
        Err(e) => {
            log::info!("部分跟进没准备成，按整次跟进的原因跳过：{}", e.message);
            Err(first)
        }
    }
}

/// 部分跟进发布前拼索引一定会拦下的暂存（[`stage_blocker`]），在跑第二遍之前就判出来（计划
/// 2026-11-22 T4；2026-11-21 使用报告 §2.2：现场第二遍跑了约 35 s，最后被暂存区拦下）。
///
/// # 为什么用 OLD → NEW 判出来的结论与发布时一样
///
/// 发布时比的是分支重放前后（`old_head → tip`）。对一条既不在 `held` 里、也没被分支提交改过的暂存
/// 路径 P：`old_head:P == old_base:P`；第二遍只把 `held` 留在旧基线上，所以 `tip:P == new_base:P`。
/// 两组输入在 P 上相同，判定也相同。所以只看这类路径；其余的照旧留到发布时判。
/// 分支落后（`lagging`）时 `old_base → old_head` 还带着 SVN 上的改动，一并排除，只会少拦。
///
/// P 的判定还看「NEW 带进来的路径」会不会与它撞名（文件 `a` 与 `a/b`，`compose` 的 `incoming`）。
/// `held` 与分支改过的路径 Q 在发布时不一定还在 `old_head → tip` 里（留下的文件两边相同），所以它们
/// 不参与提前判的撞名检查（`judge_staging` 的 `unchanged`，独立 review M-1）。真撞上的，发布时照样拦。
///
/// # 为什么判错了也不比现在危险
///
/// 这时没拿索引锁，读到的索引下一刻可能就变。判「拦」就整次跳过，一个 ref 都没动；判「不拦」照原流程
/// 走，发布时持锁重判。判定本身出错只记日志，照原流程走：这一步是提速，不是判据。
///
/// 「作者是我、早于快照吗」的线索用的是第一遍的 `plan.who`；第二遍会重读失焦快照和钩子事件，两遍之间
/// 来了新事件时同一条路径的线索可能不同（独立 review M-6）。方向同上：最多多拦一次，什么都没动，下一次
/// 自动跟进重判。
fn staging_blocks_partial(
    repo: &str,
    plan: &Plan,
    held: &BTreeMap<String, String>,
) -> Option<GitError> {
    let touched: BTreeSet<String> = match tree_diff(repo, &plan.old_base, &plan.old_head) {
        Ok(d) => d.into_iter().map(|c| c.path).collect(),
        Err(e) => {
            log::info!(
                "部分跟进前读不出分支改过的路径，照常跑第二遍：{}",
                e.message
            );
            return None;
        }
    };
    let unchanged: BTreeSet<String> = held.keys().cloned().chain(touched).collect();
    let staged = OnceCell::new();
    let facts = |p: &str| {
        plan.who
            .facts(p, staged.get_or_init(|| staged_blobs(repo)).as_ref())
    };
    let report = match judge_staging(repo, &plan.old_base, &plan.new_base, &unchanged, &facts) {
        Ok(r) => r,
        Err(e) => {
            log::info!("部分跟进前判暂存区失败，照常跑第二遍：{}", e.message);
            return None;
        }
    };
    let keep = |p: &String| !unchanged.contains(p);
    let judged = ComposeReport {
        lost: report.lost.into_iter().filter(keep).collect(),
        uncertain: report.uncertain.into_iter().filter(keep).collect(),
        ..ComposeReport::default()
    };
    stage_blocker(&judged)
}

/// 第二遍准备用的：第一遍录好的完整基线，和要留在旧基线上的文件 → 原因。
struct Partial {
    rec: Recorded,
    held: BTreeMap<String, String>,
    /// 第一遍准备开始的时刻（[`Plan::started_ms`]）。
    started_ms: i64,
    /// 第一遍读到的 HEAD 与读到它的时刻（[`Plan::head_read_ms`]）。
    old_head: String,
    head_read_ms: i64,
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

const HELD_OVERLAP: &str =
    "重放出来的结果和磁盘对不上：可能是文件里还有没提交的改动，也可能是重放合错了，要你看一眼。";
const HELD_NOT_MINE: &str =
    "分支只比磁盘多 Local-Only 补丁，但 SVN 上最后改它的不是你（或认不出是谁），\
     可能是你有意去掉的补丁。";
const HELD_CONFLICT: &str = "分支上的提交重放到 SVN 的新内容上有冲突，要你来判断。";
const HELD_LEAK: &str = "分支的 Local-Only 补丁可能已经被带上了 SVN 服务器，要你先看一眼。";

/// 能留在旧基线上的文件 → 原因。`None`：这次只能整次拦。
///
/// - 不能按文件处理的原因（没核对成服务器、重叠核对出错、分支跟进入口、磁盘是分支的旧内容）：`None`
/// - 冲突 / 泄漏 / 重放与磁盘对不上：涉及的文件
/// - 每个文件都必须是这次的**外部修改**（旧基线与新基线里都有、mode 没变、内容变了）。新增、删除
///   的文件留不住：改名是「删 + 加」，留一半基线就对不上；删掉的目录里也没有东西可留
/// - 留下之后什么都不剩（外部变化全在里面）：`None`，照原来整次拦
fn held_candidates(repo: &str, plan: &Plan) -> Option<BTreeMap<String, String>> {
    if plan.old_base == plan.new_base || !plan.report.verified || plan.overlap_err.is_some() {
        return None;
    }
    let mut held: BTreeMap<String, String> = BTreeMap::new();
    let mut hold = |paths: &mut dyn Iterator<Item = &String>, why: &str| {
        for p in paths {
            held.entry(p.clone()).or_insert_with(|| why.to_string());
        }
    };
    if let Target::Conflict(m) = &plan.target {
        // 磁盘是旧内容留不住：`stale_disk_paths` 看的是分支落后的那一段，与这次的外部变化无关，
        // 留下之后第二遍照样报（独立 review 中 2）
        if m.stale_disk {
            return None;
        }
        hold(&mut m.files.iter(), HELD_CONFLICT);
        hold(&mut m.leaks.iter().map(|l| &l.path), HELD_LEAK);
    }
    hold(&mut plan.report.leaks.iter().map(|l| &l.path), HELD_LEAK);
    let auto: BTreeSet<String> = auto_restorable(plan).into_iter().collect();
    for o in &plan.report.overlap {
        if o.matches_disk || auto.contains(&o.path) {
            continue;
        }
        let why = if plan.report.restorable.contains(&o.path) {
            HELD_NOT_MINE
        } else {
            HELD_OVERLAP
        };
        hold(&mut std::iter::once(&o.path), why);
    }
    if held.is_empty() {
        return None;
    }
    let diff = match tree_diff(repo, &plan.old_base, &plan.new_base) {
        Ok(d) => d,
        Err(e) => {
            log::warn!("部分跟进读不出基线的变化，整次拦：{}", e.message);
            return None;
        }
    };
    let modified = |p: &String| diff.iter().any(|d| d.path == *p && d.is_modification());
    if !held.keys().all(modified) {
        return None;
    }
    if diff.iter().all(|d| held.contains_key(&d.path)) {
        return None;
    }
    Some(held)
}

/// `diff-tree --raw` 的一行。
struct TreeChange {
    path: String,
    status: String,
    same_mode: bool,
}

impl TreeChange {
    /// 只改了内容：两边都在、mode 相同。
    fn is_modification(&self) -> bool {
        self.status == "M" && self.same_mode
    }
}

/// 两棵树（或 commit）之间变了的文件。不认改名：改名就是一删一加。
fn tree_diff(repo: &str, from: &str, to: &str) -> Result<Vec<TreeChange>> {
    let out = run_git(
        repo,
        &["diff-tree", "-r", "-z", "--no-renames", "--raw", from, to],
    )?;
    let mut changes = Vec::new();
    let mut fields = out.split('\0').filter(|f| !f.is_empty());
    // `:<旧 mode> <新 mode> <旧 oid> <新 oid> <状态>` 后跟路径
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, _, _, status] = parts[..] else {
            return Err(GitError::new(
                "svn_follow_partial",
                format!("读不懂 git diff-tree 的输出：{meta}"),
            ));
        };
        changes.push(TreeChange {
            path: path.to_string(),
            status: status.to_string(),
            same_mode: old_mode == new_mode,
        });
    }
    Ok(changes)
}

/// 部分基线：在完整录制的基础上，把 `held` 里的文件换回旧基线的内容与 revision。
///
/// 映射用 [`compute_map`] 重算，被留下的文件在节点状态里的 `node_rev`、`commit_rev` 换成旧基线
/// 映射记的 revision。floor 可能因此降下来（根目录 update 之后最常见），这时原来按 floor 不单列的
/// 文件按 `commit_rev > floor` 单列，规则不变。
///
/// floor 降下来之后，新 floor 与原 floor 之间删掉的文件在新 floor 上服务器还有，要有墓碑，否则
/// 服务器文件集合的审计会把它们报成漏收。完整录制只为原 floor 体检过；旧基线带的墓碑、旧基线之后
/// 加进来又删掉的文件本地都推不全（独立 review 高 1、低 3），所以按部分基线再体检一次
/// （[`confirm_tombstones`]，联网），由服务器确认。floor 没降时不用：完整录制的墓碑就够。
///
/// 完整录制的映射仍是锁内复核（[`still_valid`]）的对照：被留下的都是修改，部分基线的文件集合与
/// 完整基线相同，按节点状态重算出来的就是完整映射。
fn partial_record(
    repo: &str,
    old_base: &str,
    full: &Recorded,
    held: &BTreeMap<String, String>,
) -> Result<Recorded> {
    let old_map = read_base_map(repo, old_base)?;
    let mut args = vec!["ls-tree", "-r", "-z", old_base, "--"];
    args.extend(held.keys().map(String::as_str));
    let out = run_git(repo, &args)?;
    let mut edits = Vec::new();
    // `<mode> blob <oid>\t<路径>`
    for entry in out.split('\0').filter(|e| !e.is_empty()) {
        let (meta, path) = entry.split_once('\t').unwrap_or_default();
        if let Some(oid) = meta.split(' ').nth(2) {
            if held.contains_key(path) {
                edits.push(IndexEdit::Put {
                    path: path.to_string(),
                    oid: oid.to_string(),
                });
            }
        }
    }
    if edits.len() != held.len() {
        return Err(GitError::new(
            "svn_follow_partial",
            "要留在旧基线上的文件在旧基线里找不全。这是实现缺陷：只该留外部修改的文件。",
        ));
    }
    let idx = TempIndex::from_tree_keeping_stat(repo, &full.tree)?;
    idx.apply_edits(repo, &edits)?;
    let tree = idx.write_tree(repo)?;

    let nodes: Vec<NodeStatus> = full
        .nodes
        .iter()
        .map(|n| match held.get(&n.path) {
            Some(_) => {
                let r = old_map.rev_of(&n.path);
                NodeStatus {
                    node_rev: Some(r),
                    commit_rev: Some(r),
                    ..n.clone()
                }
            }
            None => n.clone(),
        })
        .collect();
    let files = tree_files(repo, &tree)?;
    let map_with = |gone| compute_map(&full.map.repos_root, &full.map.uuid, &files, &nodes, gone);
    let mut map = map_with(full.map.gone.clone())?;
    if map.floor < full.map.floor {
        let mut explained = full.explained.clone();
        explained.extend(held.keys().cloned());
        let new_gone =
            confirm_tombstones(repo, &read_config(repo)?, &map, &explained, &full.nodes)?;
        if !new_gone.is_empty() {
            let mut gone = map.gone.clone();
            gone.extend(new_gone);
            map = map_with(gone)?;
        }
    }
    Ok(Recorded {
        tree,
        map,
        nodes: full.nodes.clone(),
        health: full.health.clone(),
        explained: full.explained.clone(),
    })
}

/// 点「跟进」的结果与自动跟进不同的那几条，横幅上要说清楚：按钮仍然可以完成。
const TAIL_FOLLOW: &str = "点「跟进」照样可以完成。";

fn branch_behind_not_auto() -> GitError {
    GitError::new(
        "svn_auto_follow_branch_behind",
        format!(
            "当前分支落后基线，但 SVN 侧没有新内容：这是切到了旧分支，或者上次跟进遇到了冲突。\
             自动跟进只处理 SVN 侧的新内容，分支要不要跟上由你决定。{TAIL_FOLLOW}"
        ),
    )
}

/// 条件 6、7、8、11。返回第一条不满足的，按表里的顺序。
fn auto_blocker(plan: &Plan) -> Option<GitError> {
    // prepare(auto) 已经挡在前面，这里只是兜底：分支跟进入口没有新基线可发布
    if plan.old_base == plan.new_base {
        return Some(branch_behind_not_auto());
    }
    if !plan.report.verified {
        return Some(GitError::new(
            "svn_auto_follow_not_verified",
            format!(
                "这次没能向服务器核对新基线（多半是连不上 SVN 服务器）。没核对过的基线不自动发布。\
                 {TAIL_FOLLOW}报告里会标出「未经体检」。"
            ),
        ));
    }
    match &plan.target {
        Target::Tip(_) => {}
        Target::Conflict(m) if m.stale_disk => {
            return Some(GitError::new(
                "svn_auto_follow_stale_disk",
                format!(
                    "磁盘上还是这条分支的旧内容（{}），只移分支的话「本地改动」会变成把 SVN 的内容改回去。\
                     这要用会写磁盘的手动跟进，不能自动做。点「跟进」会给出手动跟进的入口。",
                    capped(m.files.clone(), "个文件")
                ),
            ))
        }
        Target::Conflict(m) => {
            // 2026-11-19 使用报告问题 1：这句原因挂在「SVN 侧有 N 个文件有新内容」的横幅下面，冲突的文件
            // 却可能不在那份列表里，第一眼像是列表里的文件冲突了。写出它是哪个 revision 改的；分支落后时
            // 再说清它为什么不在列表里
            let lag = if plan.lagging {
                // 原因与 `branch_behind_not_auto` 同一套说法：落后不只是跟进冲突一种来路（独立 review）。
                // 横幅不用这句（前端 `describeAutoFollowConflict` 按 `AutoConflict` 自己写了一份），只有托盘
                // 用；改一边记得改另一边
                "当前分支还停在更早的基线上（切到了旧分支，或者上次跟进遇到了冲突），重放要补上那之后 \
                 SVN 上的全部改动，所以冲突的文件可能不在这次的新内容里。"
            } else {
                ""
            };
            return Some(GitError::new(
                "svn_auto_follow_conflict",
                format!(
                    "当前分支的提交重放到新基线上有冲突：{}。{lag}要你来判断。点「跟进」会弹出冲突的详情。",
                    capped(conflict_names(m, &plan.who), "个文件")
                ),
            ))
        }
    };
    if !plan.report.leaks.is_empty() {
        let paths: BTreeSet<String> = plan.report.leaks.iter().map(|l| l.path.clone()).collect();
        // 重放后变空、要被丢弃的提交：内容整个在 SVN 上了，不是「可能」。只说「可能」的话，用户看报告时
        // 会以为补丁还在分支上（计划 2026-11-16-follow-report-usability 的 A）。只认当前分支：别的分支
        // 带着同一个提交时没重放（`plan_other` 见泄漏就停），提交还在那条分支上
        // 按提交去重、按说明点名：同一个提交泄漏多个文件只点一次，两个同名的提交（「wip」）各算一个
        let mut removed: Vec<(&str, String)> = Vec::new();
        for l in &plan.report.leaks {
            if l.branch == plan.branch
                && plan.report.dropped.contains(&l.commit)
                && !removed.iter().any(|(c, _)| *c == l.commit)
            {
                removed.push((&l.commit, format!("「{}」", l.subject)));
            }
        }
        let removed = if removed.is_empty() {
            String::new()
        } else {
            format!(
                "其中{}的内容都已经在 SVN 上，跟进后会从分支上移除。",
                capped(removed.into_iter().map(|(_, s)| s).collect(), "个提交")
            )
        };
        return Some(GitError::new(
            "svn_auto_follow_leak",
            format!(
                "当前分支的 Local-Only 补丁可能已经被带上了 SVN 服务器（{}）。{removed}这要你第一时间知道，\
                 不能被一次自动跟进带过去。{TAIL_FOLLOW}报告里会列出每一处。",
                capped(paths.into_iter().collect(), "个文件")
            ),
        ));
    }
    if let Some(e) = &plan.overlap_err {
        return Some(GitError::new(
            "svn_auto_follow_overlap_unknown",
            format!(
                "没能核对分支上的提交与 SVN 新内容有没有碰到同一批文件（{}），这次不自动跟进。\
                 {TAIL_FOLLOW}",
                e.message
            ),
        ));
    }
    // 方案 B：重叠但重放结果与磁盘逐字节相同的放行。「本地改动」= 磁盘 − tip，两者相同就不会有
    // W14 那种反向改动；drift 一定是 tip ≠ 磁盘，照样拦。例外是发布后会自动放回的文件
    // （[`auto_restorable`]）：放回之后磁盘 = tip（使用报告 2026-11-12 的 B）
    let auto: BTreeSet<String> = auto_restorable(plan).into_iter().collect();
    let bad: Vec<&OverlapFile> = plan
        .report
        .overlap
        .iter()
        .filter(|o| !o.matches_disk && !auto.contains(&o.path))
        .collect();
    if !bad.is_empty() {
        let mut commits: Vec<String> = Vec::new();
        for c in bad.iter().flat_map(|o| o.commits.iter()) {
            if !commits.contains(c) {
                commits.push(c.clone());
            }
        }
        let by = if commits.is_empty() {
            String::new()
        } else {
            format!("（{}）", capped(commits, "个提交"))
        };
        // 只比磁盘多 Local-Only 补丁、但不是我最后提交的：多半是我有意去掉了补丁（缺陷 7）
        let held: Vec<String> = bad
            .iter()
            .filter(|o| plan.report.restorable.contains(&o.path))
            .map(|o| o.path.clone())
            .collect();
        let why = if held.len() == bad.len() {
            format!(
                "分支只比磁盘多 Local-Only 补丁，但 SVN 上最后改它的不是你（或认不出是谁），可能是你\
                 有意去掉的补丁，不自动放回。{TAIL_FOLLOW}要放回的话，报告里有按钮。"
            )
        } else if !held.is_empty() {
            format!(
                "其中 {} 只比磁盘多 Local-Only 补丁，但 SVN 上最后改它的不是你，不自动放回；其余的可能是\
                 文件里还有没提交的改动，也可能是重放合错了，要你看一眼。{TAIL_FOLLOW}\
                 报告会逐个标出这些文件是否与磁盘一致。",
                capped(held, "个文件")
            )
        } else {
            format!(
                "可能是文件里还有没提交的改动，也可能是重放合错了，要你看一眼。{TAIL_FOLLOW}\
                 报告会逐个标出这些文件是否与磁盘一致。"
            )
        };
        return Some(GitError::new(
            "svn_auto_follow_overlap",
            format!(
                "当前分支上的提交{by}改过的文件，SVN 侧也有新内容，重放出来的结果和磁盘对不上（{}）。{why}",
                capped(bad.iter().map(|o| o.path.clone()).collect(), "个文件")
            ),
        ));
    }
    None
}

/// 发布后会自动放回的文件：能放回（`restorable`），而且 SVN 上最后一次改它的是我。
///
/// 不是我的不自动写：用户有意去掉补丁、还没提交时，`svn update` 带来别人对这个文件的改动，跟进后
/// 它同样能放回，自动写回会撤销用户的准备（计划 `2026-11-12-auto-restore-local-only.md` 的 A）。
fn auto_restorable(plan: &Plan) -> Vec<String> {
    plan.report
        .restorable
        .iter()
        .filter(|p| plan.who.is_me(p) == Some(true))
        .cloned()
        .collect()
}

const NOT_MINE: &str =
    "SVN 上最后改它的不是你（或认不出是谁），可能是你有意去掉的补丁，没有自动放回。";

/// 崩溃恢复走完的跟进：作者信息没进 journal，分不清是谁最后提交的（review M3：不能说成「不是你」）。
const RESUMED: &str =
    "这次跟进是崩溃后续上的，分不清 SVN 上最后改它的是不是你，没有自动放回。请确认后再放回。";

/// 跟进完成之后、**同步锁还拿着**时调用：放回 `auto`，结果写进 `report.restore`，`restorable`
/// 里没放回的记进待放回清单（横幅兜底）。`held` 是不在 `auto` 里的那些文件写给用户看的原因。
/// 没有可放回的文件时只修剪清单。
///
/// 跟进已经做完了，这里出什么错都不能让它变成失败：放回的前置条件不满足时，`auto` 全部记成没放回、
/// 写上原因；清单写不进去只记日志。
fn with_restore(repo: &str, report: &mut FollowReport, auto: &[String], held: &str) {
    if report.restorable.is_empty() {
        // 没有新的可放回文件也要修剪旧条目：否则失效的条目要等下一次碰巧有可放回文件的跟进才删得掉，
        // 期间每次状态刷新都白跑一遍核对（review M2）
        if let Err(e) = record_pending(repo, &[], &[]) {
            log::warn!("修剪待放回清单失败：{}", e.message);
        }
        return;
    }
    let mut out = restore_locked(repo, auto).unwrap_or_else(|e| RestoreOutcome {
        skipped: auto
            .iter()
            .map(|p| RestoreSkip {
                path: p.clone(),
                reason: format!("没能自动放回：{}", e.message),
                retry: true,
            })
            .collect(),
        ..RestoreOutcome::default()
    });
    for p in &report.restorable {
        if !auto.contains(p) {
            out.skipped.push(RestoreSkip {
                path: p.clone(),
                reason: held.to_string(),
                retry: true,
            });
        }
    }
    // 没过树这几关的（放回前置条件不满足、不是我的）也要写清是哪个补丁
    let missing: Vec<String> = report
        .restorable
        .iter()
        .filter(|p| !out.commits.contains_key(*p))
        .cloned()
        .collect();
    match local_only_commits(repo, &missing) {
        Ok(more) => out.commits.extend(more),
        Err(e) => log::warn!("读改过待放回文件的 Local-Only 提交失败：{}", e.message),
    }
    let later: Vec<String> = out
        .skipped
        .iter()
        .filter(|s| s.retry)
        .map(|s| s.path.clone())
        .collect();
    if let Err(e) = record_pending(repo, &later, &out.restored) {
        log::warn!("更新待放回清单失败：{}", e.message);
    }
    report.restore = Some(out);
}

/// 条件 11 的重叠文件：重放后留下的 commit（`new..tip`）相对各自新父提交仍改动的路径与外部变更的
/// 交集，再并上 `drift`（是它的子集，兜底），逐个核对 tip 与磁盘是否逐字节相同（方案 B）。
///
/// 按重放之后算：F2 ① 换成 SVN 版本的路径、6.10 的快照内容已经不在 commit 里了，「C1 改了 a 和
/// e、只有 a 被提交」这种情形 C1' 只剩 e，不受影响（分析 §6.12 条件 11）。
///
/// 磁盘内容按 `git add` 的过滤规则算（同 [`drift_paths`]）。tip 与磁盘都没有这个文件算相同；只差
/// 可执行位不算不同（同 [`drift_paths`] 的 review 第 5 条）；符号链接、子模块、目录一律算不同。
fn overlap_files(
    repo: &str,
    new: &str,
    tip: &str,
    external: &BTreeSet<String>,
    drift: &[String],
) -> Result<Vec<OverlapFile>> {
    let mut by_path = retained_by_path(repo, new, tip, external)?;
    for p in drift {
        by_path.entry(p.clone()).or_default();
    }
    if by_path.is_empty() {
        return Ok(Vec::new());
    }
    let r = Repository::open(repo)?;
    let tree = r.revparse_single(tip)?.peel_to_tree()?;
    let mut out: Vec<OverlapFile> = Vec::new();
    // (out 的下标, tip 的 blob)
    let mut to_hash: Vec<(usize, String)> = Vec::new();
    for (path, commits) in by_path {
        let entry = tree.get_path(Path::new(&path)).ok();
        let on_disk = Path::new(repo).join(&path).symlink_metadata().ok();
        let matches_disk = match (&entry, &on_disk) {
            (None, None) => true,
            (Some(e), Some(m)) if matches!(e.filemode(), 0o100644 | 0o100755) && m.is_file() => {
                to_hash.push((out.len(), e.id().to_string()));
                false
            }
            _ => false,
        };
        out.push(OverlapFile {
            path,
            commits,
            matches_disk,
        });
    }
    if !to_hash.is_empty() {
        let input: String = to_hash
            .iter()
            .map(|(i, _)| format!("{}\n", out[*i].path))
            .collect();
        let hashed = run_git_stdin(repo, &["hash-object", "--stdin-paths"], input.as_bytes())?;
        let disk: Vec<&str> = hashed.lines().map(str::trim).collect();
        if disk.len() != to_hash.len() {
            return Err(GitError::new(
                "svn_follow_hash_failed",
                "核对磁盘内容时 git hash-object 的输出行数对不上。这次什么都没动，请再点一次「跟进」。",
            ));
        }
        for ((i, blob), d) in to_hash.iter().zip(disk) {
            out[*i].matches_disk = d == blob;
        }
    }
    Ok(out)
}

/// 重放后留下的 commit 改过、又在外部变更里的路径 → 改过它的 commit（`短 hash 提交说明`，从新到旧）。
fn retained_by_path(
    repo: &str,
    new: &str,
    tip: &str,
    external: &BTreeSet<String>,
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut hit: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if new == tip || external.is_empty() {
        return Ok(hit);
    }
    // 每个 commit 是 `\x01<短 hash>\x02<说明>` NUL，再跟 `\n<路径>` NUL、`<路径>` NUL ……；没改任何
    // 路径的 commit 只有头（2026-11-11 实测 git 2.51）
    let out = run_git_bytes(
        repo,
        &[
            "log",
            "--format=%x01%h%x02%s",
            "--name-only",
            "--no-renames",
            "-z",
            &format!("{new}..{tip}"),
        ],
    )?;
    let mut current = String::new();
    for raw in out.split(|b| *b == 0) {
        if let Some(head) = raw.strip_prefix(b"\x01") {
            current = String::from_utf8_lossy(head).replacen('\x02', " ", 1);
            continue;
        }
        let raw = raw.strip_prefix(b"\n").unwrap_or(raw);
        if raw.is_empty() {
            continue;
        }
        // 外部路径都是 UTF-8（来自 svn 的 XML）。读不懂的路径不可能命中，但宁可不自动
        let path = std::str::from_utf8(raw).map_err(|_| {
            GitError::new(
                "svn_follow_path_not_utf8",
                "分支上的提交里有不是 UTF-8 的路径。",
            )
        })?;
        if external.contains(path) {
            let commits = hit.entry(path.to_string()).or_default();
            if !commits.contains(&current) {
                commits.push(current.clone());
            }
        }
    }
    Ok(hit)
}

/// 条件 12：拼索引时有暂存内容没能保留（三方合并冲突、二进制、删除 / mode 变化、文件与目录
/// 撞名，即 `lost`），或「作者是我但先后拿不准」（`uncertain`）。
///
/// 放行的两种，通知里都会列出来（分析 §6.12「通知」）：
/// - 三方合并干净（`Merged`）：暂存内容与 SVN 的改动都在，是分析 §6.11.1 表里确定的一行。计划
///   原写「无三方合并」，比分析的「无三方合并冲突」严，按分析（日志 Task 1「计划的错误」）
/// - `discarded`：作者是我、确定早于提交的中间版本。原内容钉在 `refs/mygitclient/follow/<opid>`
fn stage_blocker(report: &ComposeReport) -> Option<GitError> {
    let mut paths: BTreeSet<String> = report.lost.iter().cloned().collect();
    paths.extend(report.uncertain.iter().cloned());
    if paths.is_empty() {
        return None;
    }
    Some(GitError::new(
        "svn_auto_follow_stage",
        format!(
            "暂存区里有文件保不住暂存的内容（和 SVN 的改动合不到一起），或者拿不准是不是比 SVN 上的\
             更新（{}）。自动跟进不替你决定暂存内容的去留。{TAIL_FOLLOW}报告会写明每个文件怎么处理的。",
            capped(paths.into_iter().collect(), "个文件")
        ),
    ))
}

/// 自动跟进的发布：**先拼索引、后发布基线**（计划 §3 条件 12 的「结构性缺口」）。
///
/// [`publish`] 先 CAS `svn/base` 再拼索引，拼索引的决策出来时基线已经动了。这里把顺序倒过来：
/// 拿着 `.git/index.lock` 拼好索引、看过 [`stage_blocker`]，不满足就删锁、删 journal，一个 ref
/// 都没动；满足才 CAS 基线，之后与 [`publish`] 相同（[`swap_in`]）。
///
/// 崩溃恢复不用改：journal 一开始就记 [`FollowStep::PrepareIndex`]，这一步的恢复是「删掉我方的
/// 锁、清记录、重新跟进」，不管基线动没动都是一致状态（[`resume_locked`]）。代价是 index.lock
/// 多拿一次 `update-ref` 的时间。手动跟进的顺序不变：它不看决策，没理由多锁这一下。
fn publish_auto(repo: &str, opid: &str, plan: Plan) -> Result<AutoFollowOutcome> {
    let Plan {
        branch,
        old_head,
        old_base,
        new_base,
        target,
        others,
        report,
        who,
        head_read_ms,
        disk_used,
        ..
    } = plan;
    let Target::Tip(tip) = target else {
        // auto_blocker 已经挡掉了冲突
        return Ok(skipped(GitError::new(
            "svn_auto_follow_conflict",
            format!("当前分支重放有冲突，要你来判断。{TAIL_FOLLOW}"),
        )));
    };
    let mut j = publishing_journal(
        opid,
        Moves {
            branch: &branch,
            old_head: &old_head,
            old_base: &old_base,
            new_base: &new_base,
            tip: Some(tip.clone()),
            head_read_ms: disk_used.is_empty().then_some(head_read_ms),
        },
        others,
        report,
        FollowStep::PrepareIndex,
    );
    if let Err(e) = svn_journal::write(repo, &j) {
        return Ok(skipped(e));
    }
    fault::reach(fault::Point::Journaled, None);
    fault::reach(fault::Point::BeforePrepare, None);

    // 什么都还没动：失败与不满足条件 12 都是删锁、删记录、丢掉钉住的旧索引（它就是此刻的真实索引）
    let give_up = |prepared: Option<PreparedIndex>, e: GitError| -> Result<AutoFollowOutcome> {
        let pin = prepared.as_ref().map(|p| p.pinned_ref().to_string());
        drop(prepared);
        svn_journal::remove(repo)?;
        let pin = pin.unwrap_or_else(|| format!("refs/mygitclient/follow/{opid}"));
        if let Err(err) = run_git(repo, &["update-ref", "-d", &pin]) {
            log::warn!("删除钉住的索引 {pin} 失败：{}", err.message);
        }
        Ok(skipped(e))
    };
    // 步骤留在 PrepareIndex：基线还没发布，恢复不能往前移分支（见 record_prepared）
    let heads = (old_head.as_str(), tip.as_str());
    let mut prepared =
        match compose_index(repo, opid, &mut j, &who, heads, FollowStep::PrepareIndex) {
            Ok(p) => p,
            Err(e) => return give_up(None, e),
        };
    if let Some(e) = stage_blocker(&prepared.report) {
        return give_up(Some(prepared), e);
    }
    if let Err(e) = move_baseline_ref(repo, &new_base, Some(&old_base)) {
        return give_up(Some(prepared), e);
    }
    fault::reach(fault::Point::BaseMoved, Some(&mut prepared));
    // 基线发布了才能推进：从这里起恢复会把分支往前移。写不进去时基线已动、分支没动，按
    // publish 拼索引失败那样收场（一致状态，「跟进」会走分支跟进入口）
    if let Err(e) = advance(repo, &mut j, FollowStep::MoveBranch) {
        prepared.abandon();
        svn_journal::remove(repo)?;
        return Err(baseline_kept(e));
    }

    match swap_in(repo, &mut j, prepared, &branch, &old_head, &tip)? {
        FollowOutcome::Done { report } => Ok(AutoFollowOutcome::Done { report }),
        // swap_in 只会以 Done 结束；万一不是，照实交给横幅
        other => Ok(skipped(GitError::new(
            "svn_follow_index_failed",
            format!("自动跟进的结局不是「完成」：{other:?}"),
        ))),
    }
}

fn wrong_flow() -> GitError {
    GitError::new(
        "svn_follow_wrong_flow",
        "这条记录不是「跟进」留下的，请用顶部横幅上对应的按钮处理。",
    )
}

fn not_hybrid() -> GitError {
    GitError::new("svn_not_hybrid", "这个目录不是已初始化的混合仓库。")
}

fn unfinished() -> GitError {
    GitError::new(
        "svn_follow_unfinished",
        "上一次同步还没有收尾。请先在顶部横幅上处理，再跟进：两次同步的记录不能叠在一起。",
    )
}

fn refused(e: GitError) -> FollowOutcome {
    FollowOutcome::Refused {
        code: e.code,
        message: e.message,
    }
}

fn needs_manual(m: &ManualNeeded) -> FollowOutcome {
    FollowOutcome::NeedsManual {
        at: m.at.clone(),
        files: m.files.clone(),
        baseline_published: true,
        leaks: m.leaks.clone(),
        acknowledged_leaks: m.acknowledged_leaks.clone(),
        stale_disk: m.stale_disk,
        snapshot: m.snapshot.clone(),
        details: m.details.clone(),
        base: m.base.clone(),
        disk_ready: m.disk_ready,
        commit_subjects: m.commit_subjects.clone(),
    }
}

/// `wanted` 里的 commit → 提交说明，取自重放用的那份 `commits`（不多起进程）。说明为空、不在
/// `commits` 里的不列（计划 2026-12-02-follow-speedup-2.md §3.3）。
fn subjects_of<'a>(
    commits: &[ReplayCommit],
    wanted: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, String> {
    let wanted: BTreeSet<&str> = wanted.into_iter().collect();
    commits
        .iter()
        .filter(|c| wanted.contains(c.oid.as_str()) && !c.subject.is_empty())
        .map(|c| (c.oid.clone(), c.subject.clone()))
        .collect()
}

/// 给报告里出现的 commit 补上说明（[`FollowReport::commit_subjects`]）。已有的不覆盖：其他分支与当前
/// 分支共享的 commit，说明本来就相同。
fn note_subjects(report: &mut FollowReport, commits: &[ReplayCommit]) {
    let found = {
        let listed = report.dropped.iter().map(String::as_str).chain(
            [
                &report.rewritten,
                &report.snapshot,
                &report.not_rewritten,
                &report.disk_resolved,
            ]
            .into_iter()
            .flatten()
            .map(|(c, _)| c.as_str()),
        );
        subjects_of(commits, listed)
    };
    for (oid, subject) in found {
        report.commit_subjects.entry(oid).or_insert(subject);
    }
}

/// 冲突框里出现的 commit 的说明（[`FollowOutcome::NeedsManual`] 的 `commit_subjects`）。
fn manual_subjects(
    commits: &[ReplayCommit],
    at: &str,
    details: &[ConflictDetail],
    snapshot: &PathsByCommit,
) -> BTreeMap<String, String> {
    let wanted = std::iter::once(at)
        .chain(details.iter().filter_map(|d| d.commit.as_deref()))
        .chain(snapshot.iter().map(|(c, _)| c.as_str()));
    subjects_of(commits, wanted)
}

/// 冲突文件能不能直接用磁盘上的内容（[`crate::engine::svn_follow_disk`]）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DiskVerdict {
    Usable,
    /// 磁盘上就是 SVN 的新版本（[`same_as_svn`]）：能用，但用了之后你的提交对这个文件的改动会从分支上
    /// 去掉。冲突框要把这一点写给人看（2026-12-12 决策日志）。
    SameAsSvn,
    Refused {
        reason: String,
    },
}

/// 冲突框里一个冲突文件的上下文（事故分析 6.5）。11-05 那次要手工跑 git log / svn log / svn cat
/// 才看清冲突是什么。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictDetail {
    pub path: String,
    /// SVN 上最后一次改它的 revision 与作者（跟进录基线时读到的）。本次外部变更里没有它时为 `None`。
    pub svn_rev: Option<u64>,
    pub svn_author: Option<String>,
    /// SVN 上把它删了。
    pub svn_removed: bool,
    /// 第一处冲突块，标签换成人话，每一侧最多 [`PREVIEW_SIDE_LINES`] 行（见 [`preview_of`]）。二进制、太大、没有冲突标记（如修改与删除
    /// 撞上）时为 `None`。
    pub preview: Option<String>,
    /// 能不能直接用磁盘上的内容。没探测（自动跟进、试重放没走到这个文件）时为 `None`。
    #[serde(default)]
    pub disk: Option<DiskVerdict>,
    /// 这个文件在哪个原 commit 处冲突。试重放一路走下去时，后面的文件不在第一个冲突的 commit 上：
    /// 冲突框「对比你的提交」的右边要取它（独立 review 低 4）。没探测时为 `None`。
    #[serde(default)]
    pub commit: Option<String>,
}

/// 手动跟进（分析 §6.5；计划 Task 13）：对象层重放冲突时的兜底，需要人来判断，所以**只由用户显式
/// 发起，永远不自动执行**。
///
/// 前提：`svn/base` 已发布，当前分支落后它（[`FollowOutcome::NeedsManual`] 的现场）。流程是
/// `sync_in` 去掉基线那一段：
///
/// ```text
/// S1 stash → 不切基线、不跑 svn update → S9 rebase --empty=drop <svn/base> → S10 apply → S11
/// ```
///
/// 基线不动，它是真实的：「放弃」只把分支和改动放回原处。冲突、撞名、继续与放弃都走 `sync_in`
/// 的状态机，journal 的 `flow` 是 [`Flow::FollowManual`]：`continue_sync` / `abort_sync` 接手，
/// `resume_follow` 与 `sync_out` 拒绝（日志 Task 13「偏离计划」）。
pub fn manual_follow(repo: &str, opid: &str) -> Result<SyncInOutcome> {
    if detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return Err(not_hybrid());
    }
    let _lock = svn_lock::acquire(repo, opid)?;
    if let Some(j) = svn_journal::read(repo)? {
        return Err(crate::engine::svn_group_commit::unfinished_for(
            &j,
            unfinished(),
        ));
    }
    check_git_idle(repo, "svn_follow_git_busy", "手动跟进")?;
    require_index_free(repo)?;
    let branch = attached_branch(repo)?;
    let head = rev_parse(repo, "HEAD")?;
    let base = rev_parse(repo, &format!("refs/heads/{BASELINE_BRANCH}"))?;
    if is_ancestor(repo, &base, &head)? {
        return Err(GitError::new(
            "svn_follow_manual_not_needed",
            "当前分支已经在基线上，不需要手动跟进。",
        ));
    }
    let scope = branch_baseline(repo, &head, &base)?;
    require_linear(repo, &scope, &head)?;
    let cfg = read_config(repo)?;
    // 判定一致与前置校验都只读、之间工作副本没动，共用一遍全量 `svn status`（2026-11-21 使用报告
    // §2.5：现场各扫一遍，合计 5.5 s）。范围到此为止：下面的 stash 与 rebase 会改工作副本，之后的
    // 读取必须是新的
    with_scan_cache(|| -> Result<()> {
        if !matches!(check_sync_with_nodes(repo)?.0.verdict, SyncVerdict::InSync) {
            return Err(GitError::new(
                "svn_follow_manual_stale",
                "基线和工作副本又对不上了（可能又有新的外部提交，或者 SVN 操作还没做完）。手动跟进只把\
                 分支重放到已发布的基线上，请先点一次「跟进」。什么都没有改动。",
            ));
        }
        // 这个入口不录制，分析 §6.5 的前置条件没有别处把关（同分支跟进入口）
        run_preflight_with(repo, &cfg.whitelist, true)?;
        require_changes_in_whitelist(repo, &cfg.whitelist)
    })?;

    let floor = read_base_map(repo, &scope)?.floor;
    // 冲突框那次 F2 ① 换掉的，这里照样换：冲突框没列的文件，rebase 不该停在上面
    let mut replaced = svn_follow_superseded::load(repo, &branch, &head, &base);
    for (oid, paths) in manual_two_end(repo, &branch, &scope, &head, &base, &replaced) {
        replaced.entry(oid).or_default().extend(paths);
    }
    let rebase_todo = snapshot_todo(repo, &scope, &head, &base, &replaced)?;
    let mut j = Journal {
        opid: opid.to_string(),
        flow: Flow::FollowManual,
        phase: Phase::Start,
        started_at: now_secs(),
        orig_branch: Some(branch),
        orig_head: Some(head),
        baseline_rev_before: Some(floor),
        baseline_oid_before: Some(scope),
        new_baseline_oid: Some(base),
        rebase_todo,
        ..Default::default()
    };
    svn_journal::write(repo, &j)?;
    // stash 与 rebase 会让文件暂时等于 SVN 原版，IDE 这时刷新会摘掉 changelist（`svn_changelist`）
    svn_changelist::record(repo, &cfg.whitelist, opid);
    stash_wip(repo, &mut j, &cfg.whitelist)?;
    fault::reach(fault::Point::ManualStashed, None);
    // S8 在这里不切分支（HEAD 一直在原分支上），只做复核；S9 重放到 `newBaselineOid`
    from_baseline_ready(repo, &cfg, &mut j)
}

/// 手动跟进的 rebase 要逐个 pick 的 commit（事故分析 6.10，方案 §3）。
///
/// rebase 原样 pick 分支上的 commit，快照进来的 SVN 内容会和新基线撞上：对象层重放已经把它们换成了
/// SVN 版本，手动跟进不跟着换的话，11-05 那 35 个冲突在磁盘上又回来了。这里为命中的 commit 造 C'
/// （[`commit_without`]），其余照用原 commit。一个都没命中时返回空，S9 照原样 `rebase <新基线>`。
///
/// 整个 commit 都是快照内容时（C' 的树等于 C^ 的树、原 C 本来不空），不放进列表（独立 review 第 3 条）：
/// rebase 会保留「一开始就为空」的 commit，`--empty=drop` 只丢重放后才变空的，分支上就会留下一个空的
/// 「svn up 之后整包提交」，与对象层把它记成 `dropped` 不一致。一个都不剩时列表是 [`NOOP`]。
///
/// 列表放在环境变量里交给 rebase（见 `svn_sync_in::rebase_with_todo`）。放不下时（[`too_many_for_todo`]）
/// 退回原样 rebase，并记日志（独立 review 第 9 条）。
///
/// `replaced`：冲突框那次 F2 ① 换掉的（[`svn_follow_superseded`]）与两端判定（档 1）认出的
/// （[`manual_two_end`]）路径，与快照规则命中的一起换掉。
fn snapshot_todo(
    repo: &str,
    scope: &str,
    head: &str,
    new: &str,
    replaced: &Superseded,
) -> Result<Vec<String>> {
    let commits = commits_between(repo, scope, head, &FOLLOW_CODES)?;
    if too_many_for_todo(commits.len()) {
        log::warn!(
            "待重放的 commit 有 {} 个，环境变量放不下，手动跟进按原样 rebase（快照内容不按基线走）",
            commits.len()
        );
        return Ok(Vec::new());
    }
    let rule = SnapshotRule::new(repo, new);
    let mut any = false;
    let mut todo = Vec::with_capacity(commits.len());
    let mut kept: BTreeSet<String> = BTreeSet::new();
    for c in &commits {
        let mut hits = rule.paths(scope, c);
        hits.extend(replaced.get(&c.oid).into_iter().flatten().cloned());
        hits.retain(|p| !kept.contains(p));
        let oid = match commit_without(repo, c, &hits, &FOLLOW_CODES) {
            Ok(oid) => oid,
            // 对象层停在更早的冲突上，没走到这个提交，这里才发现换不了（比如那条路径原来是目录）。
            // 不能让手动跟进起不来：这个提交原样重放，撞上了 rebase 会停下来让人判断
            Err(e) if !hits.is_empty() => {
                log::warn!(
                    "手动跟进：{} 换不成 SVN 版本，照原样重放：{}",
                    short(&c.oid),
                    e.message
                );
                // 它改过的路径照常重放了，后面的提交也不能再换：换了等于丢掉后面的改动。只算真的改过的：
                // 清单里还有从前面继承来的路径，一起挡掉的话后面的提交会白白停在那些文件上
                // （第二轮 review 第 1 条）。算不出来时全挡，多停一次好过丢改动
                let changed = match c.parents.first() {
                    Some(parent) => touched_paths(repo, parent, &c.oid, &hits).unwrap_or(hits),
                    None => hits,
                };
                kept.extend(changed);
                c.oid.clone()
            }
            Err(e) => return Err(e),
        };
        if oid == c.oid {
            todo.push(oid);
            continue;
        }
        any = true;
        let trees = run_git(
            repo,
            &[
                "rev-parse",
                &format!("{oid}^{{tree}}"),
                &format!("{oid}^^{{tree}}"),
            ],
        )?;
        let mut t = trees.lines();
        // C' 换过路径所以原 C 一定改过东西；C' 再与父提交同树就是整个变空了
        if t.next() != t.next() {
            todo.push(oid);
        }
    }
    if !any {
        return Ok(Vec::new());
    }
    if todo.is_empty() {
        return Ok(vec![NOOP.to_string()]);
    }
    Ok(todo)
}

/// 手动跟进的 rebase 要换掉的档 1 路径（第二轮 review 第 1 条）。
///
/// 对象层跟进冲突时，档 1 已经把认出的文件换掉，冲突框只列剩下的；rebase 原样 pick 的话会先在那些
/// 文件上停住，冲突框说 B、合并工具里打开的却是 A。这里在对象层按 rebase 会用的规则（快照规则，
/// 加上冲突框那次 F2 ① 的结论 `superseded`）重放一遍并做两端判定，认出的路径交给 [`snapshot_todo`] 造 C'。
///
/// 只读对象，不写磁盘、不动 ref；重放用自己的 memo。出错只记日志，退回只按快照规则与 `superseded`：
/// rebase 照样会在这些文件上停住，和改动前一样，不会多丢东西。
fn manual_two_end(
    repo: &str,
    branch: &str,
    scope: &str,
    head: &str,
    new: &str,
    superseded: &Superseded,
) -> TwoEnd {
    if fault::two_end_off() {
        return BTreeMap::new();
    }
    let commits = match commits_between(repo, scope, head, &FOLLOW_CODES) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("手动跟进：列不出分支上的提交，不做两端判定：{}", e.message);
            return BTreeMap::new();
        }
    };
    // 放不进待重放列表时 rebase 原样 pick，判了也用不上
    if too_many_for_todo(commits.len()) {
        return BTreeMap::new();
    }
    let rule = SnapshotRule::new(repo, new);
    let sup = |c: &ReplayCommit| {
        let mut p = rule.paths(scope, c);
        p.extend(superseded.get(&c.oid).into_iter().flatten().cloned());
        p
    };
    let ctx = TwoEndCtx {
        branch,
        scope,
        head,
        new_base: new,
        commits: &commits,
    };
    match replay_with_two_end(repo, &ctx, &sup, &mut BTreeMap::new()) {
        Ok((_, two_end)) => two_end,
        Err(e) => {
            log::warn!("手动跟进：对象层重放出错，不做两端判定：{}", e.message);
            BTreeMap::new()
        }
    }
}

/// 待重放列表里「什么都不 pick」的那一行：分支上的 commit 全是快照内容。
pub(crate) const NOOP: &str = "noop";

/// 待重放列表放不进一个环境变量（Windows 约 32K 字符，每行 `pick <40 位 OID>\n` 46 个字符）。
/// 按分支上的 commit 数判，[`snapshot_todo`] 与 [`manual_snapshot`] 用同一个判据：冲突框说「会直接
/// 采用新基线」，手动跟进就一定是那样做的（第 2 轮 review 低危第 2 条）。
fn too_many_for_todo(commits: usize) -> bool {
    commits * 46 > 30_000
}

/// 冲突出口告诉用户的：手动跟进时哪些 commit 里的哪些路径会直接采用新基线（方案 §3）。
/// 与 [`snapshot_todo`] 用同一条规则；内容本来就等于 NEW 的不列（见 [`SnapshotRule::reported_paths`]）。
fn manual_snapshot(commits: &[ReplayCommit], rule: &SnapshotRule, scope: &str) -> PathsByCommit {
    if too_many_for_todo(commits.len()) {
        return Vec::new();
    }
    commits
        .iter()
        .filter_map(|c| {
            let p = rule.reported_paths(scope, c);
            (!p.is_empty()).then(|| (c.oid.clone(), p.into_iter().collect()))
        })
        .collect()
}

/// S1 的 stash 只收白名单，rebase 却要求整个工作区干净，白名单外的已跟踪改动放过去就是 stash 完才
/// 失败（`rebase.autoStash=false` 时 rebase 拒绝启动）。在动手之前挡住。
fn require_changes_in_whitelist(repo: &str, whitelist: &[String]) -> Result<()> {
    let names = |args: &[&str]| -> Result<BTreeSet<String>> {
        Ok(run_git(repo, args)?
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect())
    };
    let roots = normalize_roots(whitelist);
    if roots.is_empty() {
        return Ok(()); // 空 pathspec 会变成「全部」（§12.2）；空白名单由 `stash_wip` 拒绝
    }
    // 圈内圈外让 git 判，与 `stash push -- <roots>` 同一口径（大小写、路径规范化都一致）
    let mut inside: Vec<&str> = vec!["diff-index", "--name-only", "-z", "HEAD", "--"];
    inside.extend(roots.iter().map(String::as_str));
    let inside = names(&inside)?;
    let all = names(&["diff-index", "--name-only", "-z", "HEAD"])?;
    let outside: Vec<String> = all.difference(&inside).cloned().collect();
    if outside.is_empty() {
        return Ok(());
    }
    Err(GitError::new(
        "svn_follow_manual_outside_changes",
        format!(
            "白名单之外有已跟踪文件的改动，手动跟进收不走它们，rebase 也就启动不了：\n{}\n\
             请先提交或撤销这些改动。什么都没有改动。",
            list_paths(&outside)
        ),
    ))
}

// —— 准备阶段 ——

enum Target {
    /// 当前分支要移到的 NEW_TIP。
    Tip(String),
    /// 当前分支重放冲突（或磁盘上还是旧内容，`stale_disk`），只发布基线。
    Conflict(ManualNeeded),
}

/// 交给手动跟进的现场，字段见 [`FollowOutcome::NeedsManual`]。
struct ManualNeeded {
    at: String,
    files: Vec<String>,
    leaks: Vec<Leak>,
    acknowledged_leaks: Vec<Leak>,
    stale_disk: bool,
    /// 手动跟进会按 6.10 直接采用新基线版本的路径，见 [`manual_snapshot`]。
    snapshot: PathsByCommit,
    details: Vec<ConflictDetail>,
    base: String,
    disk_ready: bool,
    commit_subjects: BTreeMap<String, String>,
    /// F2 ① 在当前分支上换掉的路径。不进冲突框，存给手动跟进用（[`svn_follow_superseded`]）。
    superseded: Superseded,
}

/// 准备阶段对「用磁盘上的内容跟进」做什么（设计 2026-11-25-follow-resolve-with-disk）。
#[derive(Clone, Copy)]
enum DiskUse<'a> {
    /// 不看磁盘：自动跟进（设计 §10 问题 4 推迟到第二版）。
    Off,
    /// 冲突时探测能不能用，结果只写进冲突框。
    Probe,
    /// 用户点了按钮：能用、而且替换的文件都在这份清单里（冲突框列过的），就带着替换往下走。
    /// 新基线还得是冲突框里给人对比的那个 `base`。
    Apply {
        files: &'a BTreeSet<String>,
        base: &'a str,
        /// 冲突框里标成「磁盘上就是 SVN 的新版本」（[`DiskVerdict::SameAsSvn`]）的文件。此刻重探的结论
        /// 与它不同（比如框开着时把一个合并结果 svn revert 成了 SVN 版本），什么都不换、重画冲突框：
        /// 人没看到「提交里的改动会去掉」就不能去掉（独立 review 第 2 条）。
        same: &'a BTreeSet<String>,
    },
}

struct Plan {
    branch: String,
    old_head: String,
    /// `svn/base` 的 CAS 旧值。等于 `new_base` 时是分支跟进入口，不动基线。
    old_base: String,
    new_base: String,
    /// 分支自己的基线（[`branch_baseline`]）比 `old_base` 早：切到了旧分支，或者上次跟进只发布了基线。
    /// 这时重放要补上那之后 SVN 上的全部改动，冲突的文件不一定在这次的新内容里。
    lagging: bool,
    target: Target,
    others: Vec<BranchMove>,
    report: FollowReport,
    /// 这次录的映射。锁内要再核对一遍（R3c）；分支跟进没有录制。部分跟进时也是**完整**录制的
    /// 映射，见 [`partial_record`]。
    recorded: Option<BaseMap>,
    /// 完整录制本身，部分跟进的第二遍复用（[`prepare_auto`]）。
    rec: Option<Recorded>,
    who: Who,
    /// 条件 11 的核对没做成（[`overlap_files`] 出错）。报告里的 `overlap` 这时为空，自动跟进
    /// 不能把它当成「没有重叠」。
    overlap_err: Option<GitError>,
    /// 用磁盘内容替换的文件 → 准备时算的 blob。锁内复核磁盘还是这个（[`still_valid`]）。
    disk_used: BTreeMap<String, String>,
    /// 准备开始的时刻（unix 毫秒），收件箱清理的截点不晚于它。部分跟进的第二遍沿用第一遍的。
    started_ms: i64,
    /// `old_head` 上的提交都早于这一刻（unix 毫秒）：读到它之后立刻取的。
    head_read_ms: i64,
}

/// 判定「是不是我提交的」「早于外部提交吗」的线索（计划 Task 9）。全部拿不准时走保守分支。
struct Who {
    me: Option<String>,
    mark: Option<FollowMark>,
    /// 路径 → 最后一次提交的作者（`svn status -v` 的 `<commit author>`）。
    authors: BTreeMap<String, Option<String>>,
    /// 快照之后才进基线的路径（见 [`paths_after_mark`]）。`None`：分不清快照与外部提交的先后。
    after_mark: Option<BTreeSet<String>>,
    /// TortoiseSVN 钩子的本机事件（C1h；分析 §6.13.3）。只有钩子健康时才是 `Some`，这时按
    /// 事件判定，不再按作者猜。
    events: Option<HookEvidence>,
    /// 读收件箱的时刻，见 [`FollowReport::evidence_cutoff_ms`]。
    events_read_at_ms: Option<i64>,
    /// [`Who::only_others_changed`] 问过的：`(路径, 旧 revision, 新 revision)` → 结论。几条分支带着同一对
    /// 提交时只问一次。
    others_only: RefCell<BTreeMap<(String, u64, u64), bool>>,
    /// 问提交记录失败过。
    log_failed: Cell<bool>,
}

impl Who {
    fn gather(repo: &str, repos_root: &str, nodes: &[NodeStatus]) -> Result<Self> {
        let health = fault::pretended_hook_health().unwrap_or_else(|| quick_health(repo));
        // 先记时刻再读。钩子的 `at_ms` 取在写文件之前，所以一条事件可能时刻早于截点却没被这次
        // 读到，随后被当成已处理清掉：只是少了一条证据，落到「拿不准」（Review 2 Minor 第 1 条）
        let (events, events_read_at_ms) = match health {
            HookHealth::Healthy { .. } => {
                let at = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                (Some(read_evidence(repo)), Some(at))
            }
            _ => (None, None),
        };
        // 跟进收尾记的快照只在有钩子事件时可信：没有钩子时按基线判先后，收尾时的基线不一定含快照
        // 之前的全部 SVN 提交（部分跟进留下的冲突文件），见 `write_commit_mark`
        let mark = read_mark(repo)?.filter(|m| !m.after_follow || events.is_some());
        Ok(Self {
            me: my_svn_user(repo, repos_root),
            mark,
            authors: nodes
                .iter()
                .map(|n| (n.path.clone(), n.author.clone()))
                .collect(),
            after_mark: None,
            events,
            events_read_at_ms,
            others_only: RefCell::default(),
            log_failed: Cell::new(false),
        })
    }

    /// Check-commit 对各个 hunk 的结论。钩子不健康时没读事件，是空的：认不出来，泄漏照旧拦。
    fn hook_verdicts(&self) -> HookVerdicts<'_> {
        static NONE: BTreeSet<WarnedHunk> = BTreeSet::new();
        let e = self.events.as_ref();
        HookVerdicts {
            acknowledged: e.map_or(&NONE, |e| &e.acknowledged),
            cleared: e.map_or(&NONE, |e| &e.cleared),
        }
    }

    /// 一条分支上的泄漏，拆成（不知情的，看过警告的）。`scope` 是它的基线，`commits` 是 `scope..head`。
    fn branch_leaks(
        &self,
        repo: &str,
        branch: &str,
        scope: &str,
        commits: &[ReplayCommit],
        paths: &BTreeSet<String>,
        new_base: &str,
    ) -> Result<(Vec<Leak>, Vec<Leak>)> {
        let (leaks, known) = split_acknowledged(
            local_only_leaks(repo, branch, commits, paths, new_base)?,
            self.hook_verdicts(),
        );
        let leaks = drop_cancelled(repo, scope, commits, leaks, new_base, &|path, at_fork| {
            self.only_others_changed(repo, path, at_fork, scope, new_base)
        })?;
        Ok((leaks, known))
    }

    /// 从基线 `scope` 到 `new_base`，服务器上 `path` 的每次提交是不是都由别人做的。说不准是 `false`。
    ///
    /// 要问服务器，所以先用手头的「最后一次提交的作者」挡一道；问不通一次就不再问，免得每个文件都等到
    /// 超时。
    fn only_others_changed(
        &self,
        repo: &str,
        path: &str,
        at_fork: &[u8],
        scope: &str,
        new_base: &str,
    ) -> Result<bool> {
        let (Some(me), Some(false)) = (self.me.as_deref(), self.is_me(path)) else {
            return Ok(false);
        };
        let (old, new) = (read_base_map(repo, scope)?, read_base_map(repo, new_base)?);
        if old.gone.contains_key(path) || new.gone.contains_key(path) {
            return Ok(false);
        }
        let key = (path.to_string(), old.rev_of(path), new.rev_of(path));
        if let Some(known) = self.others_only.borrow().get(&key) {
            return Ok(*known);
        }
        // 不用 `units_cached`：它按 `svn/base` 缓存，而这时工作副本已经往前走了，external 可能换过地址
        let units = enumerate_wcs(repo, &read_config(repo)?.whitelist)?;
        let Some(url) = crate::engine::svn_wc::server_url(&units, path) else {
            return Ok(false);
        };
        if self.log_failed.get() {
            return Ok(false);
        }
        let only = changed_only_by_others(repo, &url, (key.1, at_fork), key.2, me)
            .inspect_err(|_| self.log_failed.set(true))?;
        self.others_only.borrow_mut().insert(key, only);
        Ok(only)
    }

    /// 本机提交事件里、提交开始时刻晚于失焦快照的路径（分析 §6.13.3 表第 1、3 行的前提）。
    /// 快照或 t_commit 有一个不知道，都不算：拿不准。
    fn committed_after_mark(&self, c: &CommitEvidence) -> bool {
        let mark_ms = self.mark.as_ref().and_then(|m| m.at_ms);
        matches!((mark_ms, c.t_commit_ms), (Some(m), Some(t)) if m < t)
    }

    /// 按钩子事件翻成 [`PathFacts`]（计划 Task 5 的表）。同一路径既有提交又有更新时取
    /// revision 高的那条，相同时按提交：同一个 revision 里有我的提交，这个文件就是我交的。
    fn facts_from_events(
        &self,
        ev: &HookEvidence,
        path: &str,
        staged: Option<&BTreeMap<String, String>>,
    ) -> PathFacts {
        let commit = ev
            .commits
            .iter()
            .filter(|c| c.paths.contains(path))
            .max_by_key(|c| c.revision);
        let update = ev
            .updates
            .iter()
            .filter(|u| u.paths.contains(path))
            .max_by_key(|u| u.revision);
        let uncertain = PathFacts {
            author_is_me: Some(true),
            staged_before_mark: Some(false),
        };
        match (commit, update) {
            (Some(c), u) if u.is_none_or(|u| u.revision <= c.revision) => {
                if !self.committed_after_mark(c) {
                    return uncertain;
                }
                PathFacts {
                    author_is_me: Some(true),
                    staged_before_mark: self.staged_in_mark(path, staged),
                }
            }
            (_, Some(_)) => PathFacts {
                author_is_me: Some(false),
                staged_before_mark: None,
            },
            // 钩子健康却没有事件：另一台机器、命令行 svn、IDE 插件。作者是我也不按作者丢弃（R22）
            _ => match self.is_me(path) {
                Some(true) => uncertain,
                other => PathFacts {
                    author_is_me: other,
                    staged_before_mark: None,
                },
            },
        }
    }

    /// 当前暂存是否与快照里的一样。快照把暂存的删除记成全 0；索引里没有这条路径就是暂存了删除。
    fn staged_in_mark(
        &self,
        path: &str,
        staged: Option<&BTreeMap<String, String>>,
    ) -> Option<bool> {
        let m = self.mark.as_ref()?;
        let zero = "0".repeat(m.head_oid.len());
        let now = staged?.get(path).unwrap_or(&zero);
        Some(m.staged.get(path) == Some(now))
    }

    /// 匿名提交不可能是我：`Some(false)`。用户名取不到、节点不在：`None`（D4）。
    fn is_me(&self, path: &str) -> Option<bool> {
        let me = self.me.as_deref()?;
        let author = self.authors.get(path)?;
        Some(author.as_deref() == Some(me))
    }

    /// 拼索引要的事实。`staged` 是当前索引的暂存 blob，只在持索引锁时读一次（见 [`staged_blobs`]）。
    fn facts(&self, path: &str, staged: Option<&BTreeMap<String, String>>) -> PathFacts {
        if let Some(ev) = &self.events {
            return self.facts_from_events(ev, path, staged);
        }
        let after_mark = self.after_mark.as_ref().is_some_and(|s| s.contains(path));
        PathFacts {
            author_is_me: self.is_me(path),
            // 这条路径的 SVN 提交早于快照时，快照里的暂存可能是提交之后的新内容，推不出先后
            staged_before_mark: if after_mark {
                self.staged_in_mark(path, staged)
            } else {
                None
            },
        }
    }
}

/// 有钩子事件时，我在快照之后用 TortoiseSVN 提交、而且快照的基线里还没有的路径。
///
/// 只比时刻不够：收尾快照记的是读 HEAD 的时刻（`write_commit_mark`），那之后、扫描工作副本之前就完成的
/// 提交已经在那次跟进的新基线里，那次也核对过、把没交上去的改动留在了分支上。再算一次「快照之后」，同事
/// 改到旁边时冲突块里分不清，留下的改动会被静默换掉（独立 review）。部分跟进留在旧基线上的文件，快照的
/// 基线里记的是旧 revision，照常算。基线读不出来时一条都不算，方向是少换。
fn mine_after_mark(repo: &str, who: &Who, ev: &HookEvidence) -> BTreeSet<String> {
    let Some(base) = who.mark.as_ref().and_then(|m| m.base_oid.as_deref()) else {
        return BTreeSet::new();
    };
    let map = match read_base_map(repo, base) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("快照的基线读不出来，按拿不准处理：{}", e.message);
            return BTreeSet::new();
        }
    };
    let already = |p: &str| map.gone.get(p).copied().unwrap_or_else(|| map.rev_of(p));
    ev.commits
        .iter()
        .filter(|c| who.committed_after_mark(c))
        .flat_map(|c| c.paths.iter().filter(|p| already(p) < c.revision))
        .cloned()
        .collect()
}

/// 快照之后才进基线的路径：`diff-tree <mark.base_oid> NEW`。
///
/// 「早于快照」只有在快照早于这批 SVN 提交时才说明「早于 SVN 提交」。判定 InSync 时写的快照可以
/// 比 SVN 提交新（基线已发布、分支落后），这时快照里的 commit 与暂存完全可能是提交之后的新工作
/// （Review 2 第 1 条）。旧格式没有 `base_oid`、读不到、不是 NEW 的祖先：`None`，一律算拿不准。
fn paths_after_mark(repo: &str, mark: Option<&FollowMark>, new: &str) -> Option<BTreeSet<String>> {
    let base = mark?.base_oid.as_deref()?;
    match is_ancestor(repo, base, new) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(e) => {
            log::warn!("失焦快照里的基线读不出来，按拿不准处理：{}", e.message);
            return None;
        }
    }
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--no-renames",
        "--name-only",
        base,
        new,
    ];
    let listed = crate::engine::git_read::or_cli(
        "比快照之后的基线变化",
        || {
            Ok(crate::engine::git_read::tree_changes(repo, base, new)?
                .into_iter()
                .map(|c| c.path)
                .collect())
        },
        || {
            Ok(run_git(repo, &args)?
                .split('\0')
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect())
        },
    );
    match listed {
        Ok(paths) => Some(paths),
        Err(e) => {
            log::warn!("比不出快照之后的基线变化，按拿不准处理：{}", e.message);
            None
        }
    }
}

/// 当前索引里 stage 0 的 `路径 → blob`。读不出来时 `None`，走「拿不准」。
fn staged_blobs(repo: &str) -> Option<BTreeMap<String, String>> {
    let raw = run_git_bytes(repo, &["ls-files", "--stage", "-z"]).ok()?;
    let mut map = BTreeMap::new();
    for rec in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let rec = String::from_utf8_lossy(rec);
        let (meta, path) = rec.split_once('\t')?;
        let mut f = meta.split(' ');
        let (_, oid, stage) = (f.next()?, f.next()?, f.next()?);
        if stage == "0" {
            map.insert(path.to_string(), oid.to_string());
        }
    }
    Some(map)
}

/// 从 `from` 到 `to` 真实变化的文件。作者取节点状态，不看判定：判定里 c(f) 变了不等于内容变了
/// （只改属性、提交了相同内容），而 P 与 F3 问的都是内容（计划 Task 10：只有真实内容变了的才算）。
struct External {
    changes: Vec<ExternalChange>,
    removed: Vec<String>,
}

impl External {
    fn read(repo: &str, from: &str, to: &str, nodes: &[NodeStatus]) -> Result<Self> {
        let by_path: BTreeMap<&str, &NodeStatus> =
            nodes.iter().map(|n| (n.path.as_str(), n)).collect();
        let listed: Vec<(String, String)> = crate::engine::git_read::or_cli(
            "比两个基线的树",
            || {
                Ok(crate::engine::git_read::tree_changes(repo, from, to)?
                    .into_iter()
                    .map(|c| (c.status, c.path))
                    .collect())
            },
            || {
                let out = run_git(
                    repo,
                    &[
                        "diff-tree",
                        "-r",
                        "-z",
                        "--no-renames",
                        "--name-status",
                        from,
                        to,
                    ],
                )?;
                let mut v = Vec::new();
                let mut fields = out.split('\0').filter(|f| !f.is_empty());
                while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
                    v.push((status.to_string(), path.to_string()));
                }
                Ok(v)
            },
        )?;
        let mut changes = Vec::new();
        let mut removed = Vec::new();
        for (status, path) in &listed {
            let (status, path) = (status.as_str(), path.as_str());
            if status == "D" {
                removed.push(path.to_string());
                continue;
            }
            let node = by_path.get(path);
            changes.push(ExternalChange {
                path: path.to_string(),
                rev: node
                    .and_then(|n| n.commit_rev.or(n.node_rev))
                    .unwrap_or_default(),
                author: node.and_then(|n| n.author.clone()),
            });
        }
        Ok(Self { changes, removed })
    }

    /// F3 看的变更集合（changed ∪ added ∪ removed）。
    fn paths(&self) -> BTreeSet<String> {
        self.changes
            .iter()
            .map(|c| c.path.clone())
            .chain(self.removed.iter().cloned())
            .collect()
    }

    /// F2 ①：作者是我的路径。取不到用户名时为空。
    fn mine(&self, who: &Who) -> BTreeSet<String> {
        self.changes
            .iter()
            .filter(|c| who.is_me(&c.path) == Some(true))
            .map(|c| c.path.clone())
            .collect()
    }
}

/// F2 ① 每个早于快照的 commit 换哪些路径（[`supersede_safe`]）。从旧到新依次核对：一条路径在某个
/// commit 上没通过、照常重放了，它之后的 commit 在这条路径上也不换，否则后面的改动（比如删掉前面
/// 加的一行）被换掉，删掉的内容又回来了（独立 review 第 1 条）。
///
/// Local-Only commit 不换，也不挡后面的 commit。后面的 commit 删掉补丁那几行、再用 TortoiseSVN 提交，
/// 是不让补丁上 SVN 的常规做法（2026-11-11 现场，`tests/svn_restore_local_only.rs`）：那个删除要被换掉，
/// 补丁照常重放回来，再由 9.1 放回磁盘。代价是后面的 commit **修改**补丁行时，修改同样被换掉（第二轮
/// 独立 review 第 6 条，改动之前就有）；按内容分不开「删补丁」与「改补丁」，保留原设计。
///
/// 列不出 commit、核对本身出错：一律不换。出错的 commit 把它改过的路径记进 `refused`，报告里看得到。
///
/// # 几路线索合在一起
///
/// 每路线索（[`SupersedeSource`]）说的都是「`head` 和它的祖先早于我在 `paths` 上的 SVN 提交」，
/// 一个 commit 能换的路径是它所在的各路线索的并集。线索只覆盖分支的一段前缀（`head` 的祖先），越往新
/// 能换的路径越少，所以前面 commit 上「不在线索里」的路径到后面也不会重新变成能换，按「没通过」一并
/// 挡住即可，与只有快照一路时的判法相同。
///
/// # 整条路径（[`whole_paths`]）
///
/// 线索里的路径在分支顶端 `tip` 与新基线上完全相同时，分支上（到 `tip` 为止）每个碰过它的 commit 都换，
/// 不逐个核对、不受前面没通过的挡（2026-12-09 现场 tau.py：前一个提交带着 SVN 上没有的调试行、核对
/// 不通过，后一个把文件改到与 SVN 相同，结果前一个照常重放、后一个被挡，冲突）。
///
/// # 按组提交记录的限制（`only`）
///
/// `only[p]` 是按组提交记录说「只有这些提交可以在 `p` 上换成 SVN 版本」（[`group_record_sources`]）。
/// 不在里面、又改过 `p` 的提交，在 `p` 上一律按「没通过」：不换、之后的提交在 `p` 上也被挡，压过其他
/// 所有线索与整条换（Task 0 实测：U 紧挨着 S 时，钩子事件那一路会把 U 一起换掉，U 的改动从分支上
/// 消失）。Local-Only 提交改过 `p` 时同样挡住之后的提交。`only` 为空时与原来逐字节相同。
fn supersede_plan(
    repo: &str,
    sources: &[SupersedeSource],
    only: &BTreeMap<String, BTreeSet<String>>,
    new_base: &str,
    branch: &str,
    tip: &str,
) -> BTreeMap<String, SupersedeCheck> {
    let mut plan = BTreeMap::new();
    // 每个 commit 能换的路径；`chain` 从旧到新：每路线索的 commit 本身从旧到新，父提交要么在新基线的
    // 历史里，要么在同一路里排在前面（或者更早的一路已经放进来了）
    let mut eligible: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut chain: Vec<ReplayCommit> = Vec::new();
    for s in sources.iter().filter(|s| !s.paths.is_empty()) {
        let commits = match commits_between(repo, new_base, &s.head, &FOLLOW_CODES) {
            Ok(c) => c,
            Err(e) => {
                log::warn!(
                    "F2 ①：列不出{}之前的 commit，这一路不换：{}",
                    s.from,
                    e.message
                );
                continue;
            }
        };
        for c in commits {
            match eligible.get_mut(&c.oid) {
                Some(p) => p.extend(s.paths.iter().cloned()),
                None => {
                    eligible.insert(c.oid.clone(), s.paths.clone());
                    chain.push(c);
                }
            }
        }
    }
    // 整条换的路径：分支到 `tip` 为止碰过它的 commit 都进 `chain`，`tip` 晚于线索的那段也算。
    // 只对当前分支上碰过它的 commit 强制换。快照那一路可能落在别的分支上（快照写在别的分支上时），那些
    // commit 照旧逐个核对，否则那条分支跟着重放会丢改动（独立 review）；没碰过它的 commit 不换（第二轮）
    let named: BTreeSet<String> = eligible.values().flatten().cloned().collect();
    let touching = whole_paths(repo, branch, &named, new_base, tip);
    let mut forced_on: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (c, t) in touching {
        forced_on.insert(c.oid.clone(), t.clone());
        match eligible.get_mut(&c.oid) {
            Some(p) => p.extend(t),
            None => {
                eligible.insert(c.oid.clone(), t);
                chain.push(c);
            }
        }
    }
    // 按组提交记录：不在 S 里、又改过记录路径的提交，在那条路径上不换（见函数文档）
    let only_paths: BTreeSet<String> = only.keys().cloned().collect();
    let mut deny: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if !only_paths.is_empty() {
        for c in &chain {
            let [parent] = c.parents.as_slice() else {
                continue; // 合并提交之后本来就一律不换
            };
            let touched = match touched_paths(repo, parent, &c.oid, &only_paths) {
                Ok(t) => t,
                // 读不出改过什么：按全都改过算，方向是少换
                Err(e) => {
                    log::warn!(
                        "F2 ①：读不出 {} 改过的路径，按组提交的路径一律不换：{}",
                        short(&c.oid),
                        e.message
                    );
                    only_paths.clone()
                }
            };
            let d: BTreeSet<String> = touched
                .into_iter()
                .filter(|p| only.get(p).is_some_and(|s| !s.contains(&c.oid)))
                .collect();
            if !d.is_empty() {
                if let Some(f) = forced_on.get_mut(&c.oid) {
                    f.retain(|p| !d.contains(p));
                }
                deny.insert(c.oid.clone(), d);
            }
        }
    }
    let denied = |oid: &str| deny.get(oid).cloned().unwrap_or_default();
    let forced = |oid: &str| forced_on.get(oid).cloned().unwrap_or_default();
    let everything: BTreeSet<String> = eligible.values().flatten().cloned().collect();
    // 每个 commit 要逐个核对的路径（当前分支上整条换的不用核对）
    let to_check: BTreeMap<String, BTreeSet<String>> = eligible
        .iter()
        .map(|(oid, p)| (oid.clone(), p.difference(&forced(oid)).cloned().collect()))
        .collect();
    // 要核对的 commit 的树条目先读齐，blob 一次预读（计划 2026-12-02-follow-speedup-2.md §3.2：现场 7 个
    // 文件起了 28 个 cat-file）。条目与下面循环里用的是同一份，不多读
    let mut entries: BTreeMap<String, Result<SupersedeEntries>> = BTreeMap::new();
    for c in chain.iter().filter(|c| !c.local_only) {
        if let [parent] = c.parents.as_slice() {
            if to_check[&c.oid].is_empty() {
                continue;
            }
            let read = SupersedeEntries::read(
                repo,
                &c.oid,
                parent,
                new_base,
                &to_check[&c.oid],
                &FOLLOW_CODES,
            );
            entries.insert(c.oid.clone(), read);
        }
    }
    let items: Vec<(&SupersedeEntries, &BTreeSet<String>)> = entries
        .iter()
        .filter_map(|(oid, e)| e.as_ref().ok().map(|e| (e, &to_check[oid])))
        .collect();
    let mut blobs = SupersedeBlobs::preload(repo, &items);
    // 每个 commit 之后还能换的路径
    let mut open_after: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for c in &chain {
        let [parent] = c.parents.as_slice() else {
            // 重放本来就要求线性，这里不替它报错；之后的 commit 一律不换
            open_after.insert(c.oid.clone(), BTreeSet::new());
            continue;
        };
        let open = open_after
            .get(parent)
            .cloned()
            .unwrap_or_else(|| everything.clone());
        if c.local_only {
            let d = denied(&c.oid);
            open_after.insert(
                c.oid.clone(),
                open.into_iter().filter(|p| !d.contains(p)).collect(),
            );
            continue;
        }
        let paths = &to_check[&c.oid];
        let mut blocked: BTreeSet<String> = paths.difference(&open).cloned().collect();
        blocked.extend(denied(&c.oid).intersection(paths).cloned());
        let mut check = match entries.get(&c.oid) {
            _ if paths.is_empty() => SupersedeCheck::default(),
            Some(Ok(e)) => supersede_safe(repo, &c.oid, e, paths, &blocked, &mut blobs),
            other => {
                let why = match other {
                    Some(Err(e)) => e.message.as_str(),
                    _ => "没读到树条目",
                };
                log::warn!("F2 ① 换之前的核对出错，这个 commit 照常重放：{why}");
                SupersedeCheck {
                    safe: BTreeSet::new(),
                    refused: touched_paths(repo, parent, &c.oid, paths).unwrap_or_default(),
                }
            }
        };
        check.safe.extend(forced(&c.oid));
        open_after.insert(c.oid.clone(), check.safe.clone());
        plan.insert(c.oid.clone(), check);
    }
    plan
}

/// 分支上碰过整条换路径的一个 commit，和它碰过的那几条（[`whole_paths`]）。
type Touching = (ReplayCommit, BTreeSet<String>);

/// [`supersede_plan`] 里整条换的：分支到 `tip` 为止碰过整条换路径的 commit 与各自碰过的那几条（从旧到新）。
///
/// 一条线索里的路径（有本机提交事件或快照为证），在 `tip` 与新基线里是同一个普通文件、同一个 blob：
/// 分支上的改动合起来就是 SVN 版本，每个 commit 在它上面的改动都换掉，重放到 `tip` 时内容不变，只是
/// 中间版本不再单独重放。换不换只影响历史，不影响结果，所以不需要逐个核对（2026-12-09 现场 tau.py）。
///
/// 不整条换：
/// - 有 Local-Only commit 碰过它：补丁重放回来时，与「SVN 版本已经含补丁」叠在一起，交给 F3 与泄漏检查；
/// - 有其他本地分支也含着的 commit 碰过它：重放结果按 commit 跨分支共享（`memo`、`plan_other` 用同一份
///   `superseded`），「顶端与 SVN 相同」只对当前分支成立。另一条分支从中间版本分出去时，整条换会把那条
///   分支上的改动静默丢掉；
/// - 碰过它的 commit 或其父提交里它不是普通文件（目录换成文件等）：重放只能按文件换；
/// - 分支上有合并提交：重放本来就要求线性；
/// - 读不出树条目、commit 或分支：一律不整条换，退回逐个核对。
fn whole_paths(
    repo: &str,
    branch: &str,
    named: &BTreeSet<String>,
    new_base: &str,
    tip: &str,
) -> Vec<Touching> {
    let none = Vec::new;
    if named.is_empty() {
        return none();
    }
    let read = |rev: &str| match entries_at(repo, rev, named, &FOLLOW_CODES) {
        Ok(e) => Some(e),
        Err(e) => {
            log::warn!("F2 ①：读不出 {rev} 的树条目，不整条换：{}", e.message);
            None
        }
    };
    let (Some(at_tip), Some(at_base)) = (read(tip), read(new_base)) else {
        return none();
    };
    let regular = |e: &(String, String)| e.0 == "100644" || e.0 == "100755";
    let mut whole: BTreeSet<String> = named
        .iter()
        .filter(|p| match (at_tip.get(*p), at_base.get(*p)) {
            (Some(t), Some(b)) => t == b && regular(t),
            _ => false,
        })
        .cloned()
        .collect();
    if whole.is_empty() {
        return none();
    }
    let commits = match commits_between(repo, new_base, tip, &FOLLOW_CODES) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("F2 ①：列不出分支上的 commit，不整条换：{}", e.message);
            return none();
        }
    };
    let Some(shared_upto) = shared_with_others(repo, branch, &commits) else {
        return none();
    };
    // 每个 commit 碰过的、候选里的路径。没碰过的 commit 不换：换了也不改结果，还要为它多读两次树条目；
    // 它的树里这条路径还是目录时，重放取条目会报内部错误（第二轮独立 review）
    let mut touched: Vec<BTreeSet<String>> = Vec::with_capacity(commits.len());
    for (i, c) in commits.iter().enumerate() {
        let [parent] = c.parents.as_slice() else {
            return none();
        };
        let t = match touched_paths(repo, parent, &c.oid, &whole) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("F2 ①：读不出 commit 改过的路径，不整条换：{}", e.message);
                return none();
            }
        };
        if c.local_only || shared_upto.is_some_and(|s| i <= s) {
            whole.retain(|p| !t.contains(p));
        } else if !t.is_empty() {
            // 换的是父提交与提交两边的条目：任何一边不是普通文件（目录换成文件、符号链接），不整条换
            for rev in [parent.as_str(), c.oid.as_str()] {
                match entries_at(repo, rev, &t, &FOLLOW_CODES) {
                    Ok(e) => whole.retain(|p| e.get(p).is_none_or(regular)),
                    Err(e) => {
                        log::warn!("F2 ①：读不出 {rev} 的树条目，不整条换：{}", e.message);
                        return none();
                    }
                }
            }
        }
        touched.push(t);
    }
    let touching: Vec<Touching> = commits
        .into_iter()
        .zip(touched)
        .filter(|(c, _)| !c.local_only)
        .map(|(c, t)| (c, t.intersection(&whole).cloned().collect::<BTreeSet<_>>()))
        .filter(|(_, t)| !t.is_empty())
        .collect();
    for p in &whole {
        log::info!("F2 ①：{p} 在分支顶端与 SVN 版本相同，分支上改过它的 commit 都换成 SVN 版本");
    }
    touching
}

/// 分支上（`commits`，从旧到新、线性）也在其他本地分支里的那一段的末尾下标：`Some(None)` 是一个都没有。
/// 读不出分支或公共祖先时 `None`，调用方不整条换。
///
/// 线性的分支上，与另一条分支共享的 commit 正好是两者的公共祖先及更早的，取各条分支里最靠后的那个。
fn shared_with_others(repo: &str, branch: &str, commits: &[ReplayCommit]) -> Option<Option<usize>> {
    let Some(last) = commits.last() else {
        return Some(None);
    };
    let at: BTreeMap<&str, usize> = commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.oid.as_str(), i))
        .collect();
    let branches = match local_branches(repo) {
        Ok(b) => b,
        Err(e) => {
            log::warn!("F2 ①：列不出本地分支，不整条换：{}", e.message);
            return None;
        }
    };
    let mut upto: Option<usize> = None;
    for b in branches.iter().filter(|b| b.name != branch) {
        match git_read::merge_base(repo, &last.oid, &b.oid) {
            Ok(Some(mb)) => {
                if let Some(&i) = at.get(mb.as_str()) {
                    upto = Some(upto.map_or(i, |u| u.max(i)));
                }
            }
            Ok(None) => {}
            Err(e) => {
                log::warn!(
                    "F2 ①：算不出与 {} 的公共祖先，不整条换：{}",
                    b.name,
                    e.message
                );
                return None;
            }
        }
    }
    Some(upto)
}

/// F2 ① 的一路线索：`head` 和它的祖先（新基线的历史除外）都早于我在 `paths` 上的 SVN 提交，
/// 这些 commit 在 `paths` 上的改动可以换成 SVN 版本（仍要过 [`supersede_safe`]）。
struct SupersedeSource {
    /// 写进日志的来源，如「失焦快照」「r40198 提交时的 HEAD」。
    from: String,
    head: String,
    paths: BTreeSet<String>,
}

/// 有钩子事件时，每次本机 SVN 提交**开始那一刻**的 HEAD（[`git_read::head_before`]）作为一路线索，
/// 路径取这次提交里、这次跟进带进来的那些（2026-11-30 使用报告方案 A）。
///
/// 失焦快照只在「失焦那一刻判定是一致」时才写，写漏一次，这次提交就永远落在快照之前，F2 ① 认不出
/// 它之前的中间版本（现场 11-28：一整天没写成快照，之后每次跟进都卡在同一个冲突上）。提交开始的时刻
/// 钩子已经记了，那一刻的 HEAD 在 reflog 里，不依赖失焦。
///
/// # 为什么这样认是对的
///
/// `head_before` 给的 commit 在提交开始之前就存在，它的祖先也是：都是 SVN 提交之前的工作，与快照
/// HEAD 的祖先同一个含义。之后才有的 commit（新提交、amend、rebase、跟进重放出来的）oid 都是新的，
/// 不会是它的祖先，照常重放。分支的基线若已经含这次提交，分支上的 commit 都晚于那条基线、也就晚于
/// 这次提交，同样不在里面。
///
/// 提交开始时刻不知道（Post 没配上 Pre）、reflog 里没有确定早于那一刻的记录（没开 reflog、过期）、
/// 读 reflog 出错：这一路没有，退回只看快照。
///
/// # 只认新基线里已经有这次提交的路径
///
/// 路径进了这次跟进的外部变化，不代表我那次提交也在新基线里：分支落后时路径可能是因为更早的同事改动才
/// 进来的，我的提交被部分跟进留在了旧基线上，或者工作副本里这个文件还停在提交之前。这时换成新基线的
/// 版本会丢掉提交之前的改动；文本文件 `supersede_safe` 会拦，二进制、删除、非普通文件它直接放行（独立
/// review）。所以要求新基线里这个文件的最后修改 revision 不早于我的提交，删掉的路径一律不认。
///
/// # 只看要重放的分支
///
/// 那一刻的 HEAD 可能是别的分支、或者翻历史时检出的旧 commit。只取它与当前分支 `tip` 的公共祖先：
/// 两边都有的 commit 才既早于提交、又要重放，不用为一段不重放的历史逐个核对（独立 review）。其他分支
/// 因此只能靠快照一路，与改动前相同。
fn reflog_sources(
    repo: &str,
    who: &Who,
    changes: &[ExternalChange],
    tip: &str,
) -> Vec<SupersedeSource> {
    let Some(ev) = &who.events else {
        return Vec::new();
    };
    let rev_in_new: BTreeMap<&str, u64> =
        changes.iter().map(|c| (c.path.as_str(), c.rev)).collect();
    // 同一个 HEAD 的几次提交合成一路，少列几次 commit
    let mut by_head: BTreeMap<String, (Vec<u64>, BTreeSet<String>)> = BTreeMap::new();
    for c in &ev.commits {
        let paths: BTreeSet<String> = c
            .paths
            .iter()
            .filter(|p| rev_in_new.get(p.as_str()).is_some_and(|r| *r >= c.revision))
            .cloned()
            .collect();
        if paths.is_empty() {
            continue;
        }
        let Some(t) = c.t_commit_ms else {
            log::info!("F2 ①：r{} 不知道提交开始的时刻，不按 reflog 认", c.revision);
            continue;
        };
        let shared = git_read::head_before(repo, t).and_then(|h| match h {
            Some(h) => git_read::merge_base(repo, &h, tip),
            None => Ok(None),
        });
        match shared {
            Ok(Some(head)) => {
                let e = by_head.entry(head).or_default();
                e.0.push(c.revision);
                e.1.extend(paths);
            }
            Ok(None) => log::info!(
                "F2 ①：reflog 里没有早于 r{} 提交、又与当前分支相连的记录",
                c.revision
            ),
            Err(e) => log::warn!(
                "F2 ①：读 reflog 出错，r{} 不按 reflog 认：{}",
                c.revision,
                e.message
            ),
        }
    }
    by_head
        .into_iter()
        .map(|(head, (revs, paths))| SupersedeSource {
            from: format!(
                "{} 提交时的 HEAD",
                revs.iter()
                    .map(|r| format!("r{r}"))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
            head,
            paths,
        })
        .collect()
}

/// 按组提交记录（`svn_group_record`）给的线索：每条记录一路，路径取 F 里这次跟进带进来、且新基线里
/// 不早于记录 revision 的那些（与 [`reflog_sources`] 同一条理由：路径进来了不代表这次提交也进来了）；
/// `head` 取提交时的 HEAD 与当前分支 `tip` 的公共祖先。同时返回 `only`：路径 → 可以换的提交（S 的并集）；
/// 和 `settled`：新基线里的 revision 就是某条记录那次提交的路径，之后没有人再交过。只用来决定报告里要不要
/// 提醒，不影响换不换。
///
/// 公共祖先已经在新基线的历史里（记录里的提交早被改写或跟进掉了）时，这条记录对这次跟进没有用，
/// 它的限制也不加：否则一条过期记录会挡住之后 TortoiseSVN 提交在同一路径上的正常替换。
///
/// 读不出公共祖先的一路跳过，限制也不加：没有这一路时 S 的提交不在 `chain` 里，本来就不会被换。
fn group_record_sources(
    repo: &str,
    changes: &[ExternalChange],
    new_base: &str,
    tip: &str,
) -> (
    Vec<SupersedeSource>,
    BTreeMap<String, BTreeSet<String>>,
    BTreeSet<String>,
) {
    let rev_in_new: BTreeMap<&str, u64> =
        changes.iter().map(|c| (c.path.as_str(), c.rev)).collect();
    let mut sources = Vec::new();
    let mut only: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut settled: BTreeSet<String> = BTreeSet::new();
    for r in read_group_records(repo) {
        let paths: BTreeSet<String> = r
            .paths
            .iter()
            .filter(|p| rev_in_new.get(p.as_str()).is_some_and(|v| *v >= r.rev))
            .cloned()
            .collect();
        if paths.is_empty() {
            continue;
        }
        let head = match git_read::merge_base(repo, &r.head, tip) {
            Ok(Some(h)) => h,
            Ok(None) => continue,
            Err(e) => {
                log::warn!(
                    "F2 ①：按组提交 r{} 读不出公共祖先，这一路不认：{}",
                    r.rev,
                    e.message
                );
                continue;
            }
        };
        match run_git_code(repo, &["merge-base", "--is-ancestor", &head, new_base]) {
            Ok((1, _)) => {}
            Ok((0, _)) => continue,
            Ok((code, _)) => {
                log::warn!(
                    "F2 ①：按组提交 r{} 判断不了是否已跟进（git 退出 {code}），这一路不认",
                    r.rev
                );
                continue;
            }
            Err(e) => {
                log::warn!(
                    "F2 ①：按组提交 r{} 判断不了是否已跟进，这一路不认：{}",
                    r.rev,
                    e.message
                );
                continue;
            }
        }
        for p in &paths {
            only.entry(p.clone())
                .or_default()
                .extend(r.commits.iter().cloned());
            if rev_in_new.get(p.as_str()) == Some(&r.rev) {
                settled.insert(p.clone());
            }
        }
        sources.push(SupersedeSource {
            from: format!("按组提交 r{}", r.rev),
            head,
            paths,
        });
    }
    (sources, only, settled)
}

fn check_git_version(repo: &str) -> Result<()> {
    /// 进程内只问一次「够新」：PATH 上的 git 不会在应用运行中变旧。不够新的结果不记，用户
    /// 升级 git 之后不用重启应用（性能 P3：每次跟进省一个子进程）。
    static NEW_ENOUGH: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    let text = match fault::pretended_git_version() {
        Some(v) => v,
        None if NEW_ENOUGH.get().is_some() => return Ok(()),
        None => run_git(repo, &["--version"])?,
    };
    if git_version_ok(&text) {
        if fault::pretended_git_version().is_none() {
            let _ = NEW_ENOUGH.set(());
        }
        return Ok(());
    }
    Err(GitError::new(
        "svn_follow_git_too_old",
        format!(
            "跟进需要 git ≥ {}.{}（重放用 merge-tree --merge-base，合并暂存用 merge-file \
             --object-id），当前是「{}」。请升级 git。什么都没有改动。",
            MIN_GIT.0,
            MIN_GIT.1,
            text.trim()
        ),
    ))
}

/// HEAD 附着在非基线分支上。
pub(crate) fn attached_branch(repo: &str) -> Result<String> {
    match current_branch(repo)? {
        None => Err(GitError::new(
            "svn_follow_detached_head",
            "HEAD 没有附着在分支上。跟进要移动当前分支，请先切回一个分支。",
        )),
        Some(b) if b == BASELINE_BRANCH => Err(GitError::new(
            "svn_follow_on_baseline",
            format!("当前在基线分支 `{BASELINE_BRANCH}` 上。基线由本应用维护，请先切回工作分支。"),
        )),
        Some(b) => Ok(b),
    }
}

/// 外部 git 正拿着索引锁：这时动手，基线发布之后拼索引才失败。
pub(crate) fn require_index_free(repo: &str) -> Result<()> {
    let lock = git_dir(repo)?.join("index.lock");
    if lock.exists() {
        return Err(GitError::new(
            "svn_index_busy",
            format!(
                "另一个 git 进程正在占用这个仓库的索引（{}）。等它结束再跟进；如果确认没有 git 在跑，\
                 那是上一次崩溃留下的残锁，手工删掉该文件即可。",
                lock.display()
            ),
        ));
    }
    Ok(())
}

/// 这条分支是从哪个基线分出来的：`merge-base`，且必须是一条基线 commit。
///
/// 通常就是 `svn/base`。分支落后（上次只发布了基线、用户切到了旧分支）时更早。commit 清单
/// 两种写法相同（`A..B` 本来就排除 A 的全部祖先），差别在「外部变了什么」：只看 `svn/base..NEW`
/// 会漏掉上一个基线带进来的路径，F2 ① 与 F3 都看不到它们。
pub(crate) fn branch_baseline(repo: &str, head: &str, base: &str) -> Result<String> {
    let unrelated = || {
        GitError::new(
            "svn_follow_branch_unrelated",
            "当前分支和基线的分叉点不是一条基线 commit，分不清哪些提交是这条分支自己的。\
             请把历史整理成从基线分出来的样子，再跟进。",
        )
    };
    let Some(scope) = crate::engine::git_read::merge_base(repo, head, base)? else {
        return Err(unrelated());
    };
    read_base_map(repo, &scope).map_err(|_| unrelated())?;
    Ok(scope)
}

/// 预检与 F1–F3。**一个 ref 都不动**：基线 commit 与重放结果只是对象。
///
/// `auto`：自动跟进只接 ExternallyAdvanced（日志 Task 1「偏离计划」），分支跟进入口在录制之前就停。
/// `partial`：部分自动跟进的第二遍（[`prepare_auto`]）。按钮走的整次跟进恒为 `None`。
fn prepare(repo: &str, auto: bool, partial: Option<&Partial>, disk: DiskUse) -> Result<Plan> {
    if detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return Err(not_hybrid());
    }
    check_git_version(repo)?;
    svn_lock::assert_not_syncing(repo)?;
    // 预检要跑 `svn status` / `svn info` 读 wc.db，而它在锁外跑：这期间用户点了「更新」，同步拿锁后
    // 要等它读完再动手（2026-11-27 事故报告第 ① 条，第二轮独立 review 第 3 条）。登记随本函数返回
    // 注销，调用方之后自己拿锁，不会等到自己身上
    let _read = svn_lock::background_read(repo)?;
    // 收件箱清理的截点（[`FollowReport::evidence_cutoff_ms`]）：在读工作副本之前取。之后才到的事件，
    // 这次的基线不一定含它。部分跟进的第二遍复用第一遍的录制，截点也沿用第一遍的（2026-12-09 现场：
    // 第二遍重新取截点，录制之后提交的 r40269 被当成已处理清掉）
    let started_ms = partial.map_or_else(unix_now_ms, |p| p.started_ms);
    if let Some(j) = svn_journal::read(repo)? {
        return Err(crate::engine::svn_group_commit::unfinished_for(
            &j,
            unfinished(),
        ));
    }
    check_git_idle(repo, "svn_follow_git_busy", "跟进")?;
    require_index_free(repo)?;
    let branch = attached_branch(repo)?;
    let old_head = rev_parse(repo, "HEAD")?;
    // 在读 HEAD 之后取：HEAD 上的提交都早于它，收尾快照拿它与 SVN 提交比先后（见 `write_commit_mark`）。
    // 不能用 `started_ms`：那是读 HEAD 之前，部分跟进的第二遍还沿用第一遍的，两遍之间可能有新提交。
    // 第二遍的 HEAD 没变时，第一遍读到它的时刻同样成立，而且更早
    let head_read_ms = match partial {
        Some(p) if p.old_head == old_head => p.head_read_ms,
        _ => unix_now_ms(),
    };
    fault::reach(fault::Point::HeadRead, None);
    let old_base = rev_parse(repo, &format!("refs/heads/{BASELINE_BRANCH}"))?;
    let cfg = read_config(repo)?;

    let (status, nodes) = check_sync_with_nodes(repo)?;
    let scope = branch_baseline(repo, &old_head, &old_base)?;

    // F1：只有 ExternallyAdvanced 要录新基线
    let mut recorded = None;
    let mut full_rec = None;
    let mut held_back = Vec::new();
    let (new_base, nodes, changes, removed, verified, mut who) = match status.verdict {
        SyncVerdict::WcLocked { dirs } => {
            return Err(GitError::new(
                "svn_follow_wc_locked",
                format!(
                    "工作副本被 SVN 锁着（{}），多半是 TortoiseSVN 或 IDE（Rider、IDEA）的 SVN \
                     操作还在进行，或者中途被杀掉了。等它结束；\
                     如果已经没有 SVN 操作在跑，用 TortoiseSVN 的 Clean up 清掉，再跟进。",
                    crate::engine::svn_sync::locked_dirs_text(&dirs)
                ),
            ))
        }
        SyncVerdict::Diverged { node_rev, .. } | SyncVerdict::PinnedReset { node_rev, .. } => {
            return Err(GitError::new(
                "svn_follow_diverged",
                format!(
                    "工作副本有文件退回到了基线之前（r{node_rev}）。跟进只处理 SVN 侧前进的情形，\
                     请先处理顶部的失同步横幅。"
                ),
            ))
        }
        SyncVerdict::ExternallyAdvanced {
            changed,
            added,
            removed,
        } => {
            let full = match partial {
                Some(p) => p.rec.clone(),
                None => record_from_old_base(repo, &cfg, &old_base)?,
            };
            fault::reach(fault::Point::Recorded, None);
            let rec = match partial {
                Some(p) => partial_record(repo, &old_base, &full, &p.held)?,
                None => full.clone(),
            };
            let held: Vec<HeldBack> = partial
                .map(|p| {
                    p.held
                        .iter()
                        .map(|(path, reason)| HeldBack {
                            path: path.clone(),
                            reason: reason.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let who = Who::gather(repo, &rec.map.repos_root, &rec.nodes)?;
            let mut changes: Vec<ExternalChange> = changed
                .into_iter()
                .chain(added)
                .filter(|c| !held.iter().any(|h| h.path == c.path))
                .collect();
            changes.sort_by(|a, b| (a.rev, &a.path).cmp(&(b.rev, &b.path)));
            let summary = summary_lines(&changes, removed.len(), who.me.as_deref());
            let new_base = create_baseline_commit_with(
                repo,
                &rec.tree,
                Some(&old_base),
                &rec.map,
                &summary,
                None,
            )?;
            let verified = matches!(rec.health, Health::Verified { .. });
            recorded = Some(full.map.clone());
            full_rec = Some(full);
            held_back = held;
            (new_base, rec.nodes, changes, removed, verified, who)
        }
        // 判定说没有新内容，分支也已在基线上：真的没事可做
        SyncVerdict::InSync if scope == old_base => {
            return Err(GitError::new(
                "svn_follow_nothing_to_do",
                "基线已经和工作副本一致，分支也在基线上，没有要跟进的。",
            ))
        }
        SyncVerdict::InSync if auto => return Err(branch_behind_not_auto()),
        // 分支跟进入口：以现有的 svn/base 为 NEW。不录制，也就没有 R1 那道检查，这里补上
        SyncVerdict::InSync => {
            run_preflight_with(repo, &cfg.whitelist, true)?;
            let map = read_baseline_map(repo)?;
            let who = Who::gather(repo, &map.repos_root, &nodes)?;
            let ext = External::read(repo, &scope, &old_base, &nodes)?;
            (old_base.clone(), nodes, ext.changes, ext.removed, true, who)
        }
    };

    // 分支落后时要看从它自己的基线起的全部变化，不只是这一次的判定
    let ext = External::read(repo, &scope, &new_base, &nodes)?;
    let paths = ext.paths();
    who.after_mark = paths_after_mark(repo, who.mark.as_ref(), &new_base);
    // F2 ①：早于失焦快照的 commit 里，被我在快照之后用 TortoiseSVN 提交过的路径取 SVN 版本
    // 有钩子事件时，「我在快照之后提交的」直接取本机提交事件，不按作者猜（分析 §6.13.3 表第 3 行）
    let mine: BTreeSet<String> = match &who.events {
        Some(ev) => mine_after_mark(repo, &who, ev),
        None => ext.mine(&who),
    };
    let replaceable: BTreeSet<String> = match &who.after_mark {
        Some(after) => mine.intersection(after).cloned().collect(),
        None => BTreeSet::new(),
    };
    let mut sources: Vec<SupersedeSource> = who
        .mark
        .as_ref()
        .filter(|_| !replaceable.is_empty())
        .map(|m| SupersedeSource {
            from: "失焦快照".to_string(),
            head: m.head_oid.clone(),
            paths: replaceable.clone(),
        })
        .into_iter()
        .collect();
    // 快照写漏时也认得出（2026-11-30 使用报告方案 A）
    sources.extend(reflog_sources(repo, &who, &ext.changes, &old_head));
    // 按组提交自己的记录：不看钩子健康，带着「只许换哪些提交」（计划 2026-12-17 Task 3b）
    let (group_sources, only, settled) =
        group_record_sources(repo, &ext.changes, &new_base, &old_head);
    sources.extend(group_sources);
    // 换之前逐个提交核对，改动不全在 SVN 版本里就不换（2026-11-26 使用报告第 6.2 节）
    let mut plan = supersede_plan(repo, &sources, &only, &new_base, &branch, &old_head);
    // 上一次冲突框之后又点了一次「跟进」：这期间失焦会盖掉快照，重算可能认不出上次换掉的。分支、HEAD、
    // 新基线都没变，上次核对过的结论照样成立
    if new_base == old_base {
        for (oid, paths) in svn_follow_superseded::load(repo, &branch, &old_head, &new_base) {
            let check = plan.entry(oid).or_default();
            check.refused.retain(|p| !paths.contains(p));
            check.safe.extend(paths);
        }
    }
    // 事后排查要的输入与结论（2026-11-30 使用报告方案 D：现场只能从 reflog 和收件箱倒推当时的快照）
    // 性能记录不带路径、分支名、错误原文（设计 2026-11-12-performance-monitor-design §4.5）：只记数量、
    // revision 号、毫秒时刻和 10 位 oid。oid 不是仓库内容，现场倒推要拿它对 reflog
    crate::engine::perf::mark("follow.supersede", || {
        let short = |s: &str| s.chars().take(10).collect::<String>();
        let mark = who.mark.as_ref();
        // `r40198@1764311447000+`：revision、提交开始时刻、是否晚于快照（`+` 晚于，`-` 不晚于）
        let hook_commits = who.events.as_ref().map(|e| {
            e.commits
                .iter()
                .map(|c| {
                    let at = c.t_commit_ms.map_or("?".to_string(), |t| t.to_string());
                    let after = if who.committed_after_mark(c) {
                        '+'
                    } else {
                        '-'
                    };
                    format!("r{}@{at}{after}", c.revision)
                })
                .collect::<Vec<_>>()
                .join(" ")
        });
        // `<HEAD 前 10 位>:<路径数>`，第一路是快照（有快照且有可换路径时）
        let source_list = sources
            .iter()
            .map(|s| format!("{}:{}", short(&s.head), s.paths.len()))
            .collect::<Vec<_>>()
            .join(" ");
        // `<commit 前 10 位>:<能换的路径数>/<没换的路径数>`
        let commit_list = plan
            .iter()
            .map(|(oid, c)| format!("{}:{}/{}", short(oid), c.safe.len(), c.refused.len()))
            .collect::<Vec<_>>()
            .join(" ");
        serde_json::json!({
            "markAtMs": mark.and_then(|m| m.at_ms),
            "markHead": mark.map(|m| short(&m.head_oid)),
            "markBase": mark.and_then(|m| m.base_oid.as_deref().map(short)),
            "markAfterFollow": mark.map(|m| m.after_follow),
            "hookCommits": hook_commits,
            "lagging": scope != old_base,
            "incoming": paths.len(),
            "replaceableByMark": replaceable.len(),
            "sources": source_list,
            "commits": commit_list,
        })
    });
    let superseded = |c: &ReplayCommit| -> BTreeSet<String> {
        // Local-Only 不是中间版本：换成 SVN 版本等于把本地补丁静默扔掉（Review 2 第 2 条）。
        // 真的被带上服务器时重放会变空或冲突，由 F3 与冲突出口接手
        if c.local_only {
            return BTreeSet::new();
        }
        plan.get(&c.oid).map(|s| s.safe.clone()).unwrap_or_default()
    };
    // 6.10：快照进来的 SVN 内容按基线走。规则按分支自己的基线算，其他分支在 `plan_other` 里另拼
    let snapshot = SnapshotRule::new(repo, &new_base);
    let current = |c: &ReplayCommit| -> BTreeSet<String> {
        let mut p = superseded(c);
        p.extend(snapshot.paths(&scope, c));
        p
    };

    let map_floor = read_base_map(repo, &new_base)?.floor;
    let mut report = FollowReport {
        new_floor: map_floor,
        verified,
        changes,
        removed,
        evidence: if who.events.is_some() {
            Evidence::Hooks
        } else {
            Evidence::Heuristic
        },
        evidence_cutoff_ms: who.events_read_at_ms.map(|t| t.min(started_ms)),
        held_back,
        ..Default::default()
    };

    // F2 当前分支。memo 跨分支共享：共享的 commit 只重放一次（R20）
    let mut memo = BTreeMap::new();
    let commits = commits_between(repo, &scope, &old_head, &FOLLOW_CODES)?;
    // 6.10 的快照规则仍可能把 F2 ① 没换的路径换掉，那些已经列在 `snapshot` 里，这里不再列，免得两节
    // 说法相反（第二轮独立 review 第 5 条）
    report.not_rewritten = commits
        .iter()
        .filter_map(|c| plan.get(&c.oid).map(|s| (c, s)))
        .map(|(c, s)| {
            let by_snapshot = snapshot.paths(&scope, c);
            let kept: Vec<String> = s.refused.difference(&by_snapshot).cloned().collect();
            (c.oid.clone(), kept)
        })
        .filter(|(_, kept)| !kept.is_empty())
        .collect();
    let (first, two_end) = replay_with_two_end(
        repo,
        &TwoEndCtx {
            branch: &branch,
            scope: &scope,
            head: &old_head,
            new_base: &new_base,
            commits: &commits,
        },
        &current,
        &mut memo,
    )?;
    // 档 1 换掉的文件之后的每一步都要带上：冲突框的试重放、报告里按来源分开
    let current = |c: &ReplayCommit| -> BTreeSet<String> {
        let mut p = current(c);
        p.extend(two_end.get(&c.oid).into_iter().flatten().cloned());
        p
    };
    let own_rule = |c: &ReplayCommit| -> BTreeSet<String> {
        let mut p = superseded(c);
        p.extend(two_end.get(&c.oid).into_iter().flatten().cloned());
        p
    };
    // F2 ① 核对没通过、档 1 又认出来换掉了的，不再列进「没换成 SVN 版本」：两节说法相反
    for (oid, kept) in report.not_rewritten.iter_mut() {
        if let Some(t) = two_end.get(oid) {
            kept.retain(|p| !t.contains(p));
        }
    }
    report.not_rewritten.retain(|(_, kept)| !kept.is_empty());
    // 设计 2026-11-25-follow-resolve-with-disk：冲突时看磁盘上的内容能不能直接用。替换后的重放
    // 结果不进 memo（`ReplayOpts::resolved`），其他分支照旧
    let mut probe = match (&first, disk) {
        (Replayed::Conflict { .. }, DiskUse::Probe | DiskUse::Apply { .. }) => {
            let branch = BranchReplay {
                repo,
                scope: &scope,
                head: &old_head,
                new_base: &new_base,
                commits: &commits,
                superseded: &current,
            };
            // 试重放会走到第一次重放没走到的提交，那里的意外失败（superseded 碰到目录、merge-tree
            // 异常退出）不能把本来的冲突框变成 Refused、连基线都不发布（独立 review 中 2）
            Some(
                probe_disk(&branch, &mut memo, &first, &ext)
                    .unwrap_or_else(|e| probe_failed(repo, &first, &ext, &e)),
            )
        }
        _ => None,
    };
    let mut disk_used = BTreeMap::new();
    let replayed = match (disk, probe.as_mut()) {
        (DiskUse::Apply { files, base, same }, Some(p))
            if p.ready.is_some()
                && new_base == base
                && p.used.keys().all(|f| files.contains(f))
                && p.same == *same =>
        {
            disk_used = std::mem::take(&mut p.used);
            p.ready.take().unwrap_or(first)
        }
        _ => first,
    };
    let stale = match &replayed {
        Replayed::Moved { tip, .. } => stale_disk_paths(repo, &scope, &old_base, &old_head, tip)?,
        Replayed::Conflict { .. } => Vec::new(),
    };
    let superseded_all = || -> Superseded {
        commits
            .iter()
            .map(|c| (c.oid.clone(), superseded(c)))
            .filter(|(_, p)| !p.is_empty())
            .collect()
    };
    let mut overlap_err = None;
    let (target, others) = match replayed {
        Replayed::Conflict {
            at, files, tree, ..
        } => {
            // F3 也要算：分支没重放，但补丁可能已经上了服务器，用户要在手动跟进之前知道
            let (leaks, acknowledged_leaks) =
                who.branch_leaks(repo, &branch, &scope, &commits, &paths, &new_base)?;
            let (files, details, disk_ready) = match probe {
                Some(p) => {
                    let ready = p.ready.is_some();
                    (p.files, p.details, ready)
                }
                None => {
                    let details = conflict_details(repo, &files, &tree, &ext);
                    (files, details, false)
                }
            };
            let snapshot = manual_snapshot(&commits, &snapshot, &scope);
            let commit_subjects = manual_subjects(&commits, &at, &details, &snapshot);
            (
                Target::Conflict(ManualNeeded {
                    at,
                    files,
                    leaks,
                    acknowledged_leaks,
                    stale_disk: false,
                    snapshot,
                    details,
                    base: new_base.clone(),
                    disk_ready,
                    commit_subjects,
                    superseded: superseded_all(),
                }),
                Vec::new(),
            )
        }
        // 重放得上，但只移 HEAD 会在「本地改动」里造出反向修改：交给会写磁盘的手动跟进
        Replayed::Moved { .. } if !stale.is_empty() => {
            let (leaks, acknowledged_leaks) =
                who.branch_leaks(repo, &branch, &scope, &commits, &paths, &new_base)?;
            let snapshot = manual_snapshot(&commits, &snapshot, &scope);
            let commit_subjects = manual_subjects(&commits, &old_head, &[], &snapshot);
            (
                Target::Conflict(ManualNeeded {
                    at: old_head.clone(),
                    files: stale,
                    leaks,
                    acknowledged_leaks,
                    stale_disk: true,
                    snapshot,
                    details: Vec::new(),
                    base: new_base.clone(),
                    disk_ready: false,
                    commit_subjects,
                    superseded: superseded_all(),
                }),
                Vec::new(),
            )
        }
        Replayed::Moved {
            tip,
            dropped,
            rewritten,
            resolved,
        } => {
            // 丢弃的提交在分支上什么都没留下，没有要用户确认的
            report
                .not_rewritten
                .retain(|(oid, _)| !dropped.contains(oid));
            // 按组提交就是这个文件最近一次 SVN 提交时，留下哪些是用户自己选的，照常重放正是要的结果。
            // 选中了却留在分支上的照旧列
            for (oid, kept) in report.not_rewritten.iter_mut() {
                kept.retain(|p| {
                    !settled.contains(p) || only.get(p).is_some_and(|s| s.contains(oid))
                });
            }
            report.not_rewritten.retain(|(_, kept)| !kept.is_empty());
            report.dropped = dropped;
            report.disk_resolved = resolved;
            let (snap, own) = split_snapshot(rewritten, &commits, &own_rule, &snapshot, &scope);
            report.rewritten = own;
            report.snapshot = snap;
            add_two_end(&mut report, &two_end);
            // `not_rewritten` 在重放之前就按同一份 `commits` 填好了，这里一并补说明
            note_subjects(&mut report, &commits);
            // 只是告警：核对本身出错（文件被独占锁住之类）不能让跟进失败（review 第 6 条）
            report.drift = drift_paths(repo, &new_base, &tip, &paths).unwrap_or_else(|e| {
                log::warn!("核对重放结果与磁盘时出错，跳过：{}", e.message);
                Vec::new()
            });
            // B：每个对不上的文件差几行。drift 的磁盘就是新基线的 blob（`drift_paths` 按这个挑的），
            // 所以比新基线 → tip 就行，不读磁盘。出错只是少一行字
            report.drift_lines = git_read::line_stats(repo, &new_base, &tip, &report.drift)
                .unwrap_or_else(|e| {
                    log::warn!("统计对不上的文件差几行时出错，跳过：{}", e.message);
                    BTreeMap::new()
                });
            if !report.drift.is_empty() {
                report.drift_range = Some(DriftRange {
                    from: new_base.clone(),
                    to: tip.clone(),
                });
            }
            // 9.1：只读挑出能放回的。出错只是少一个按钮
            report.restorable = restorable_paths(repo, &new_base, &tip, &report.drift)
                .unwrap_or_else(|e| {
                    log::warn!("判断能否放回 Local-Only 补丁时出错，跳过：{}", e.message);
                    Vec::new()
                });
            // 条件 11 的逐文件核对。手动跟进只写进报告；出错时自动跟进不做（auto_blocker）
            match overlap_files(repo, &new_base, &tip, &paths, &report.drift) {
                Ok(o) => report.overlap = o,
                Err(e) => {
                    log::warn!("核对重叠文件与磁盘时出错，跳过：{}", e.message);
                    overlap_err = Some(e);
                }
            }
            // F3：按原始 commit 算，不受 F2 ① 换路径影响。手动跟进不拦，只告警（§6.12 条件 8 管自动）
            // 用户在提交框里看过警告的 hunk 拆出去：只留档，不拦自动跟进（设计 2026-11-16-tsvn-acknowledged-leaks）
            (report.leaks, report.acknowledged_leaks) =
                who.branch_leaks(repo, &branch, &scope, &commits, &paths, &new_base)?;
            let others = plan_others(
                repo,
                &OthersCtx {
                    current: &branch,
                    prev_base: previous_baseline(repo, &old_base, &new_base)?.as_deref(),
                    new_base: &new_base,
                    paths: &paths,
                    superseded: &superseded,
                    snapshot: &snapshot,
                    who: &who,
                },
                &mut memo,
                &mut report,
            )?;
            (Target::Tip(tip), others)
        }
    };

    Ok(Plan {
        branch,
        old_head,
        lagging: scope != old_base,
        old_base,
        new_base,
        target,
        others,
        report,
        recorded,
        rec: full_rec,
        who,
        overlap_err,
        disk_used,
        started_ms,
        head_read_ms,
    })
}

/// [`probe_disk`] 本身出错时的结论：第一次重放的冲突文件照旧列出，全部标成「核对时出错」。
fn probe_failed(repo: &str, first: &Replayed, ext: &External, e: &GitError) -> DiskProbe {
    log::warn!("探测能否用磁盘内容时出错：{}", e.message);
    let (files, details) = match first {
        Replayed::Conflict {
            at, files, tree, ..
        } => {
            let mut details = conflict_details(repo, files, tree, ext);
            for d in &mut details {
                d.commit = Some(at.clone());
                d.disk = Some(DiskVerdict::Refused {
                    reason: format!("核对时出错：{}", e.message.trim()),
                });
            }
            (files.clone(), details)
        }
        Replayed::Moved { .. } => (Vec::new(), Vec::new()),
    };
    DiskProbe {
        files,
        details,
        ready: None,
        used: BTreeMap::new(),
        same: BTreeSet::new(),
    }
}

/// 当前分支这一次重放的输入，[`probe_disk`] 照同样的输入再重放。
#[derive(Clone, Copy)]
struct BranchReplay<'a> {
    repo: &'a str,
    scope: &'a str,
    head: &'a str,
    new_base: &'a str,
    commits: &'a [ReplayCommit],
    superseded: &'a dyn Fn(&ReplayCommit) -> BTreeSet<String>,
}

/// [`probe_disk`] 的结果。
struct DiskProbe {
    /// 试重放一路遇到的冲突文件，从第一个冲突的 commit 起。
    files: Vec<String>,
    /// 与 `files` 同序，每个都带着 [`ConflictDetail::disk`]。
    details: Vec<ConflictDetail>,
    /// 全部能用、带着替换把整条分支重放干净时的结果（[`Replayed::Moved`]）。
    ready: Option<Replayed>,
    /// 替换的文件 → 磁盘 blob。
    used: BTreeMap<String, String>,
    /// `used` 里按「磁盘上就是 SVN 的新版本」用的（[`DiskVerdict::SameAsSvn`]）。
    same: BTreeSet<String>,
}

/// 试重放的结果里，按「磁盘上就是 SVN 的新版本」用过的文件（[`same_as_svn`]）是不是都还是新基线的样子。
/// 后面的提交只改了这个文件的别处时重放不冲突，改动会留在分支上，这时为假。
fn same_kept(repo: &str, new_base: &str, tip: &str, same: &BTreeSet<String>) -> Result<bool> {
    if same.is_empty() {
        return Ok(true);
    }
    Ok(entries_at(repo, tip, same, &FOLLOW_CODES)?
        == entries_at(repo, new_base, same, &FOLLOW_CODES)?)
}

/// 冲突文件里，跟进前磁盘上的内容就是 SVN 新版本的那些，与各自的结果（取 SVN 那一边，即 stage 2）。
///
/// 2026-12-12 决策日志（修法 C）：work 上只有落后的中间版本、最终版在磁盘上直接交了 SVN 时，每个改过它的
/// 提交单独重放都会冲突。磁盘 = 新基线时不需要把磁盘内容归到某个提交：每一轮都取 SVN 那一边，最后的
/// 结果就是磁盘。所以不受「只有一个提交改过它」和逐行核对的限制（设计 2026-11-25 §10 问题 1、3 的特例）。
///
/// 只在冲突框里由人点按钮时用（不自动）：分不清「中间版本」和「为了只提交一部分，临时从磁盘上撤掉的
/// 改动」，后者用了就从分支上没了（`a_partial_tortoise_commit_with_a_conflict_elsewhere_is_not_superseded`）。
///
/// 要求：stage 2 的 blob 就是新基线里这个文件的 blob（之前的轮次没把别的改动合进来）、两边都是普通文件、
/// 磁盘上按 `git add` 的过滤规则算出的 blob 与它相同；`core.fileMode` 为真时可执行位也要相同。读不出来
/// 一律不算，交给原来的判法。
fn same_as_svn(
    repo: &str,
    new_base: &str,
    files: &BTreeMap<String, Vec<ConflictStage>>,
) -> BTreeMap<String, Resolution> {
    let regular = |m: &str| m == "100644" || m == "100755";
    let paths: BTreeSet<String> = files.keys().cloned().collect();
    let Ok(at_base) = entries_at(repo, new_base, &paths, &FOLLOW_CODES) else {
        return BTreeMap::new();
    };
    let file_mode = file_mode_tracked(repo);
    let mut candidates: Vec<(&String, &ConflictStage)> = Vec::new();
    for (path, stages) in files {
        let Some(ours) = stages.iter().find(|s| s.stage == 2) else {
            continue;
        };
        let Some((mode, oid)) = at_base.get(path) else {
            continue;
        };
        if !regular(&ours.mode) || ours.mode != *mode || ours.oid != *oid {
            continue;
        }
        let Ok(meta) = Path::new(repo).join(path).symlink_metadata() else {
            continue;
        };
        if !meta.is_file() || (file_mode && executable(&meta) != (ours.mode == "100755")) {
            continue;
        }
        candidates.push((path, ours));
    }
    if candidates.is_empty() {
        return BTreeMap::new();
    }
    let input: String = candidates.iter().map(|(p, _)| format!("{p}\n")).collect();
    let Ok(out) = run_git_stdin(repo, &["hash-object", "--stdin-paths"], input.as_bytes()) else {
        return BTreeMap::new();
    };
    let disk: Vec<&str> = out.lines().map(str::trim).collect();
    if disk.len() != candidates.len() {
        return BTreeMap::new();
    }
    candidates
        .into_iter()
        .zip(disk)
        .filter(|((_, ours), d)| ours.oid == *d)
        .map(|((p, ours), _)| {
            (
                p.clone(),
                Resolution {
                    mode: ours.mode.clone(),
                    blob: ours.oid.clone(),
                },
            )
        })
        .collect()
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

/// `core.fileMode`：交给 git 做布尔解析（`1` / `yes` 之类，见 `svn_include_check`）。只有明确为真时才看
/// 可执行位：Windows 上默认是假，git 不看它。
fn file_mode_tracked(repo: &str) -> bool {
    matches!(
        run_git_code(repo, &["config", "--bool", "--get", "core.fileMode"]),
        Ok((0, out)) if out.trim() == "true"
    ) && cfg!(unix)
}

/// 冲突文件能不能用磁盘内容，能的话带着替换继续试重放（设计 2026-11-25 §11 第 5 条）：
/// 冲突 → 判这批文件 → 全部能用就加进替换、从头再重放 → 下一个冲突。任何一个不能用就停，
/// 第一版全有或全无（§10 问题 2）。
///
/// `memo` 照常传：冲突之前的 commit 命中第一次重放的结果，OID 与其他分支共用的一致；替换过的
/// commit 及之后的不会写进去（`ReplayOpts::resolved`）。
fn probe_disk(
    b: &BranchReplay,
    memo: &mut BTreeMap<String, String>,
    first: &Replayed,
    ext: &External,
) -> Result<DiskProbe> {
    let BranchReplay {
        repo,
        scope,
        head,
        new_base,
        commits,
        superseded,
    } = *b;
    let Replayed::Conflict {
        at,
        files,
        tree,
        stages,
    } = first
    else {
        return Err(GitError::new(
            FOLLOW_CODES.failed,
            "内部错误：没有冲突却去探测磁盘",
        ));
    };
    let mut round = (at.clone(), files.clone(), tree.clone(), stages.clone());
    let mut given: BTreeMap<String, BTreeMap<String, Resolution>> = BTreeMap::new();
    let mut probe = DiskProbe {
        files: Vec::new(),
        details: Vec::new(),
        ready: None,
        used: BTreeMap::new(),
        same: BTreeSet::new(),
    };
    // 每一轮至少解决一个 commit，轮数不会超过 commit 数
    for _ in 0..=commits.len() {
        let (at, files, tree, stages) = round;
        // 没有文件条目的冲突（目录被拆到两处之类）没有可替换的东西
        if files.is_empty() {
            probe.used.clear();
            return Ok(probe);
        }
        let mut wanted: BTreeMap<String, Vec<ConflictStage>> = files
            .iter()
            .map(|f| (f.clone(), stages.get(f).cloned().unwrap_or_default()))
            .collect();
        let local_only = commits.iter().any(|c| c.oid == at && c.local_only);
        let same = same_as_svn(repo, new_base, &wanted);
        wanted.retain(|f, _| !same.contains_key(f));
        let checks = check_disk(repo, scope, head, &wanted);
        let mut all_usable = true;
        // 同一个文件在后面的 commit 里又冲突（磁盘 = SVN 时会这样）：冲突框里只列一次
        let fresh: Vec<String> = files
            .iter()
            .filter(|f| !probe.files.contains(f))
            .cloned()
            .collect();
        let mut details = conflict_details(repo, &fresh, &tree, ext);
        for f in files.iter().filter(|f| probe.files.contains(f)) {
            if let Some(d) = probe.details.iter_mut().find(|d| &d.path == f) {
                details.push(d.clone());
            }
        }
        for d in &mut details {
            if d.commit.is_none() {
                d.commit = Some(at.clone());
            }
            if let Some(r) = same.get(&d.path) {
                d.disk = Some(if local_only {
                    all_usable = false;
                    DiskVerdict::Refused {
                        reason: "这是 Local-Only 提交，磁盘上没有补丁：用 SVN 的版本会把补丁丢掉"
                            .to_string(),
                    }
                } else if probe.used.get(&d.path).is_none_or(|b| *b == r.blob) {
                    probe.used.insert(d.path.clone(), r.blob.clone());
                    probe.same.insert(d.path.clone());
                    given
                        .entry(at.clone())
                        .or_default()
                        .insert(d.path.clone(), r.clone());
                    DiskVerdict::SameAsSvn
                } else {
                    all_usable = false;
                    DiskVerdict::Refused {
                        reason: "核对时出错：替换之后这个文件又冲突了".to_string(),
                    }
                });
                continue;
            }
            match checks.get(&d.path) {
                Some(DiskCheck::Usable(r)) if !probe.used.contains_key(&d.path) => {
                    d.disk = Some(DiskVerdict::Usable);
                    probe.used.insert(d.path.clone(), r.blob.clone());
                    given
                        .entry(at.clone())
                        .or_default()
                        .insert(d.path.clone(), r.clone());
                }
                Some(DiskCheck::Refused(why)) => {
                    all_usable = false;
                    d.disk = Some(DiskVerdict::Refused {
                        reason: why.clone(),
                    });
                }
                // 替换过的文件在后面的 commit 里又冲突：前置检查保证只有一个 commit 改过它，到这里是
                // 判断与重放对不上，不猜
                _ => {
                    all_usable = false;
                    d.disk = Some(DiskVerdict::Refused {
                        reason: "核对时出错：替换之后这个文件又冲突了".to_string(),
                    });
                }
            }
        }
        for d in details {
            match probe.details.iter_mut().find(|x| x.path == d.path) {
                Some(x) => *x = d,
                None => {
                    probe.files.push(d.path.clone());
                    probe.details.push(d);
                }
            }
        }
        if !all_usable {
            probe.used.clear();
            return Ok(probe);
        }
        let resolved = |c: &ReplayCommit| given.get(&c.oid).cloned().unwrap_or_default();
        let rules = Rules {
            superseded,
            resolved: &resolved,
        };
        match replay_branch(repo, scope, head, new_base, commits, rules, memo)? {
            Replayed::Moved { ref tip, .. } if !same_kept(repo, new_base, tip, &probe.same)? => {
                // 冲突框说「这个文件会变成 SVN 的新版本、提交里的改动会去掉」，可后面有提交只改了这个
                // 文件的别处、重放时没冲突，改动照样留在分支上（独立 review 第 1 条）。说到做不到，不用
                for d in &mut probe.details {
                    if probe.same.contains(&d.path) {
                        d.disk = Some(DiskVerdict::Refused {
                            reason: "分支上还有别的提交改过这个文件：用 SVN 的版本跟进之后，分支上的它也不会是磁盘上的样子"
                                .to_string(),
                        });
                    }
                }
                probe.used.clear();
                probe.same.clear();
                return Ok(probe);
            }
            moved @ Replayed::Moved { .. } => {
                probe.ready = Some(moved);
                return Ok(probe);
            }
            Replayed::Conflict {
                at,
                files,
                tree,
                stages,
            } => round = (at, files, tree, stages),
        }
    }
    probe.used.clear();
    Ok(probe)
}

/// 录新基线（分析 §6.3）。候选索引从旧基线树起步、沿用真实索引的 stat，免得每次跟进都把白名单
/// 全量哈希一遍（[`TempIndex::from_tree_keeping_stat`]）。
///
/// 原来从空索引起步，为的是甩掉服务器上已删除的文件；从旧基线起步时它们磁盘上已经不在，
/// `add -A` 照样摘掉。**文件集合**上不等价的只有一种：旧基线里有现在已不算 W 的文件（白名单或
/// 扩展名收窄过），它是已跟踪文件，`add -A` 会留下它，R2c 的纳入集合核对随即报
/// `include_set_mismatch`。这时退回空索引按原来的口径再录一次。
///
/// 集合之外还有两处与空索引不同（独立 review 2026-11-01 实测），都与 git 自己对真实索引的口径一致：
/// - mode：filemode=false 时沿用旧基线条目的 mode，不再每次归一成 100644（有意，见测试
///   `a_recording_from_the_old_base_keeps_its_file_modes`）。
/// - 过滤规则（autocrlf、`.gitattributes` 的 eol / filter）改了之后，stat 没变的文件不会按新规则
///   重新 clean，blob 仍是旧规则的结果；体检比的是磁盘与服务器，看不出来。已迁移的仓库由
///   `.git/info/attributes` 钉住 text / eol（`svn_attributes`），基本碰不到；碰到时「重建基线」
///   从空索引录，可以纠正。
///
/// 本地改过的文件同理：服务器版本没变的沿用上次取到的 blob，不再逐个 `svn cat`
/// （`svn_base_blobs`：服务器版本与上次取的时候完全相同才用，判据与取舍写在那里）。
fn record_from_old_base(repo: &str, cfg: &SvnConfig, old_base: &str) -> Result<Recorded> {
    let idx = TempIndex::from_tree_keeping_stat(repo, old_base)?;
    match record_mixed_for_follow(repo, cfg, &idx) {
        Err(e) if e.code == "include_set_mismatch" => {
            log::info!(
                "从旧基线起步的候选索引多收了文件，退回空索引重录：{}",
                e.message
            );
            record_mixed_for_follow(repo, cfg, &TempIndex::empty(repo)?)
        }
        r => r,
    }
}

/// 分支落后时，磁盘上仍是旧 HEAD 内容、而 HEAD 一移到 `tip` 就会显示成反向修改的路径
/// （Review 3 第 2 条）。
///
/// 场景：「仅切换」或外部工具切到含旧基线的分支，git 把旧内容写回磁盘，SVN 看着已修改，git 看着
/// 干净；判定仍是 InSync、`headBehindBase`。对象层跟进只移 HEAD 不写磁盘，「本地改动」就成了把
/// SVN 的内容撤回去，`commit -a` 会造出回退 commit。手动跟进的 rebase 会把新内容写回磁盘。
///
/// 只看 `scope..old_base` 改过的路径（分支落后的那一段，`scope == old_base` 时为空）里，HEAD 与
/// `tip` 不同的那些：不扫整个工作区。磁盘内容用 `hash-object --stdin-paths` 算，与 `git add`
/// 一样按 attributes 做 autocrlf / eol 转换（2026-11-01 实测 git 2.51：`--stdin-paths` 逐个按路径
/// 过滤，与 `--path` 结果相同）。HEAD 里没有的路径，磁盘上也没有才算旧内容。符号链接、子模块不判，
/// 按不是旧内容处理（与改动前相同）。
fn stale_disk_paths(
    repo: &str,
    scope: &str,
    old_base: &str,
    old_head: &str,
    tip: &str,
) -> Result<Vec<String>> {
    if scope == old_base {
        return Ok(Vec::new());
    }
    let lagging: BTreeSet<String> = run_git(
        repo,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-only",
            scope,
            old_base,
        ],
    )?
    .split('\0')
    .filter(|p| !p.is_empty())
    .map(str::to_string)
    .collect();
    // raw 格式：`:<旧 mode> <新 mode> <旧 oid> <新 oid> <状态>` NUL `<路径>` NUL
    let raw = run_git(
        repo,
        &["diff-tree", "-r", "-z", "--no-renames", old_head, tip],
    )?;
    let mut stale = Vec::new();
    let mut to_hash: Vec<(String, String)> = Vec::new();
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        if !lagging.contains(path) {
            continue;
        }
        let meta: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let (Some(mode), Some(head_oid)) = (meta.first(), meta.get(2)) else {
            continue;
        };
        let on_disk = Path::new(repo).join(path).symlink_metadata();
        if head_oid.bytes().all(|b| b == b'0') {
            if on_disk.is_err() {
                stale.push(path.to_string());
            }
        } else if (*mode == "100644" || *mode == "100755")
            && on_disk.map(|m| m.is_file()).unwrap_or(false)
        {
            to_hash.push((path.to_string(), head_oid.to_string()));
        }
    }
    if !to_hash.is_empty() {
        let input: String = to_hash.iter().map(|(p, _)| format!("{p}\n")).collect();
        let out = run_git_stdin(repo, &["hash-object", "--stdin-paths"], input.as_bytes())?;
        let disk: Vec<&str> = out.lines().map(str::trim).collect();
        if disk.len() != to_hash.len() {
            return Err(GitError::new(
                "svn_follow_hash_failed",
                "核对磁盘内容时 git hash-object 的输出行数对不上。这次什么都没动，请再点一次「跟进」。",
            ));
        }
        for ((p, head_oid), d) in to_hash.iter().zip(disk) {
            if d == head_oid {
                stale.push(p.clone());
            }
        }
    }
    stale.sort();
    Ok(stale)
}

/// (原 commit, 路径) 的列表，报告里 `rewritten` / `snapshot` 的形状。
type PathsByCommit = Vec<(String, Vec<String>)>;

/// 把重放换过的路径按来源分开：(6.10 快照内容, F2 ① 我自己提交到 SVN 的)。两条规则都命中的
/// 算 F2 ①：那是我自己的提交，「你已经提交到了 SVN」比「多半是快照」更准。
fn split_snapshot(
    rewritten: PathsByCommit,
    commits: &[ReplayCommit],
    f2: &dyn Fn(&ReplayCommit) -> BTreeSet<String>,
    rule: &SnapshotRule,
    scope: &str,
) -> (PathsByCommit, PathsByCommit) {
    let mut snap = Vec::new();
    let mut own = Vec::new();
    for (oid, paths) in rewritten {
        let (hits, reported, mine) = match commits.iter().find(|c| c.oid == oid) {
            Some(c) => (rule.paths(scope, c), rule.reported_paths(scope, c), f2(c)),
            None => (BTreeSet::new(), BTreeSet::new(), BTreeSet::new()),
        };
        let mut s = Vec::new();
        let mut o = Vec::new();
        for p in paths {
            if mine.contains(&p) || !hits.contains(&p) {
                o.push(p);
            } else if reported.contains(&p) {
                s.push(p);
            }
            // 其余：快照命中、且 commit 里的内容本来就与 NEW 相同，换不换都一样，不报（review 第 7 条）
        }
        if !s.is_empty() {
            snap.push((oid.clone(), s));
        }
        if !o.is_empty() {
            own.push((oid, o));
        }
    }
    (snap, own)
}

/// 冲突预览里每一侧（新基线 / 共同的旧版本 / 你的提交）最多几行。按侧限，不按总行数限（6.5 review M1：
/// SVN 那一侧一长，「你的提交」就整段看不到了）。冲突框是给人扫一眼的，完整内容在手动跟进时由合并工具给。
pub const PREVIEW_SIDE_LINES: usize = 6;
/// 单行最多几个字符：minified 的 JSON / JS 一行就能有几百 KB。
pub const PREVIEW_LINE_CHARS: usize = 200;
/// 预览最多给几个冲突文件：11-05 那次有 37 个，全取既慢又没人看。按取成功的计（review L1）。
const PREVIEW_FILES: usize = 5;
/// 最多尝试几个文件：前面的都是二进制或修改与删除撞上时，后面的文本冲突也要有机会。
const PREVIEW_TRIES: usize = 10;
/// 超过这个大小的冲突文件不读预览。
const PREVIEW_MAX_BYTES: u64 = 512 * 1024;

/// 每个冲突文件的上下文（事故分析 6.5）。SVN 侧的作者与 revision 来自这次录基线时的外部变更清单，
/// 不额外跑 svn；预览来自 merge-tree 的冲突树，只读 git 对象。预览读失败只是没有预览。
fn conflict_details(
    repo: &str,
    files: &[String],
    tree: &str,
    ext: &External,
) -> Vec<ConflictDetail> {
    let mut shown = 0;
    files
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let change = ext.changes.iter().find(|c| &c.path == path);
            let preview = if shown < PREVIEW_FILES && i < PREVIEW_TRIES {
                conflict_preview(repo, tree, path)
            } else {
                None
            };
            if preview.is_some() {
                shown += 1;
            }
            ConflictDetail {
                path: path.clone(),
                svn_rev: change.map(|c| c.rev).filter(|r| *r > 0),
                svn_author: change.and_then(|c| c.author.clone()),
                svn_removed: ext.removed.contains(path),
                preview,
                disk: None,
                commit: None,
            }
        })
        .collect()
}

/// 冲突树里 `path` 的第一处冲突块（见 [`preview_of`]）。先问大小再读（review L2：二进制冲突时树里
/// 留的是整份原文件，Unity 资源能有几百 MB）。不是 UTF-8 的（国内 Unity 工程里 GBK 的 `.cs` 常见）
/// 照样给，开头说一句可能是乱码（review L3）。
fn conflict_preview(repo: &str, tree: &str, path: &str) -> Option<String> {
    let spec = format!("{tree}:{path}");
    let size: u64 = run_git(repo, &["cat-file", "-s", &spec])
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if size > PREVIEW_MAX_BYTES {
        return None;
    }
    let bytes = run_git_bytes(repo, &["cat-file", "blob", &spec]).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(&bytes) {
        Ok(text) => preview_of(text),
        Err(_) => preview_of(&String::from_utf8_lossy(&bytes))
            .map(|p| format!("（不是 UTF-8 编码，中文可能显示为乱码）\n{p}")),
    }
}

/// 文本里第一处冲突块，标签换成人话。merge-tree 的标签是 OID；重放时「我们这边」是新基线（第 2 个及
/// 以后的 commit 冲突时还含着你之前已重放的提交），「他们那边」是被重放的 commit，与 rebase 的方向相同
/// （11-05 用户用外部合并工具时就弄反过）。
///
/// 每一侧最多 [`PREVIEW_SIDE_LINES`] 行，多出的写「…（还有 N 行）」；分隔线与 `>>>>>>> 你的提交` 总是在。
/// 单行截到 [`PREVIEW_LINE_CHARS`] 个字符。没有冲突标记时为 `None`。
pub fn preview_of(text: &str) -> Option<String> {
    fn flush(out: &mut Vec<String>, side: &mut Vec<String>) {
        let n = side.len();
        out.extend(side.drain(..).take(PREVIEW_SIDE_LINES));
        if n > PREVIEW_SIDE_LINES {
            out.push(format!("…（还有 {} 行）", n - PREVIEW_SIDE_LINES));
        }
    }
    fn clip(line: &str) -> String {
        if line.chars().count() <= PREVIEW_LINE_CHARS {
            return line.to_string();
        }
        let mut s: String = line.chars().take(PREVIEW_LINE_CHARS).collect();
        s.push('…');
        s
    }
    let mut out: Vec<String> = Vec::new();
    let mut side: Vec<String> = Vec::new();
    let mut inside = false;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if !inside {
            if line.starts_with("<<<<<<<") {
                inside = true;
                out.push("<<<<<<< 新基线（SVN）".to_string());
            }
            continue;
        }
        if line.starts_with("|||||||") {
            flush(&mut out, &mut side);
            out.push("||||||| 共同的旧版本".to_string());
        } else if line == "=======" {
            flush(&mut out, &mut side);
            out.push("=======".to_string());
        } else if line.starts_with(">>>>>>>") {
            flush(&mut out, &mut side);
            out.push(">>>>>>> 你的提交".to_string());
            return Some(out.join("\n"));
        } else {
            side.push(clip(line));
        }
    }
    if !inside {
        return None;
    }
    // 没有收尾标记（文件被截断之类）：有多少给多少
    flush(&mut out, &mut side);
    Some(out.join("\n"))
}

/// 对象层跟进重放后，分支 tip 与磁盘对不上的文件（方案 §4；PR 119 遗留）。
///
/// 只看本次外部变更改过的路径（`external`，`scope..NEW`）里 tip 与 NEW 不同的。磁盘等于 NEW 的
/// 版本，说明 SVN 对这个文件没有本地修改（磁盘 = BASE = NEW），我的 commit 里对它的改动要么已经在
/// SVN 上、要么不在磁盘上了，正确的 tip 应当等于 NEW；tip 却是别的内容，就是合错了。tip 有、NEW 与
/// 磁盘都没有的，是被带回来的 SVN 已删文件。磁盘是别的内容（我还没交给 SVN 的改动）时判断不了，
/// 不报。符号链接、子模块不判。磁盘内容按 `git add` 的过滤规则算（同 [`stale_disk_paths`]）。
fn drift_paths(
    repo: &str,
    new: &str,
    tip: &str,
    external: &BTreeSet<String>,
) -> Result<Vec<String>> {
    if new == tip || external.is_empty() {
        return Ok(Vec::new());
    }
    // raw 格式：`:<旧 mode> <新 mode> <旧 oid> <新 oid> <状态>` NUL `<路径>` NUL；旧 = NEW，新 = tip
    let raw = run_git(repo, &["diff-tree", "-r", "-z", "--no-renames", new, tip])?;
    let mut drift = Vec::new();
    let mut to_hash: Vec<(String, String)> = Vec::new();
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        if !external.contains(path) {
            continue;
        }
        let meta: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let (Some(mode), Some(new_oid), Some(tip_oid), Some(status)) =
            (meta.first(), meta.get(2), meta.get(3), meta.get(4))
        else {
            continue;
        };
        // 只差 mode（filemode=false 下提交过 `--chmod=+x`）：内容没对不上，不报（review 第 5 条）
        if new_oid == tip_oid {
            continue;
        }
        let on_disk = Path::new(repo).join(path).symlink_metadata();
        if status.starts_with('A') {
            // NEW 里没有、tip 里有：磁盘上也没有就是被带回来的
            if on_disk.is_err() {
                drift.push(path.to_string());
            }
        } else if (*mode == "100644" || *mode == "100755")
            && on_disk.map(|m| m.is_file()).unwrap_or(false)
        {
            to_hash.push((path.to_string(), new_oid.to_string()));
        }
    }
    if !to_hash.is_empty() {
        let input: String = to_hash.iter().map(|(p, _)| format!("{p}\n")).collect();
        let out = run_git_stdin(repo, &["hash-object", "--stdin-paths"], input.as_bytes())?;
        let disk: Vec<&str> = out.lines().map(str::trim).collect();
        if disk.len() != to_hash.len() {
            return Err(GitError::new(
                "svn_follow_hash_failed",
                "核对磁盘内容时 git hash-object 的输出行数对不上。这次什么都没动，请再点一次「跟进」。",
            ));
        }
        for ((p, new_oid), d) in to_hash.iter().zip(disk) {
            if d == new_oid {
                drift.push(p.clone());
            }
        }
    }
    drift.sort();
    Ok(drift)
}

enum Replayed {
    Moved {
        tip: String,
        dropped: Vec<String>,
        rewritten: Vec<(String, Vec<String>)>,
        /// 冲突时采用了磁盘内容的 (原 commit, 路径)，见 [`ReplayOpts::resolved`]。
        resolved: Vec<(String, Vec<String>)>,
    },
    Conflict {
        at: String,
        files: Vec<String>,
        /// merge-tree 的冲突树，见 [`ReplayOutcome::Conflict`]。
        tree: String,
        stages: BTreeMap<String, Vec<ConflictStage>>,
    },
}

fn require_linear(repo: &str, scope: &str, head: &str) -> Result<()> {
    assert_linear(repo, scope, head).map_err(|e| {
        if e.code == "sync_in_merge_in_range" {
            GitError::new(
                "svn_follow_merge_in_range",
                "这条分支基线之后有 merge commit，而且内容还没有全部提交到 SVN。跟进要把提交重放到\
                 新基线上，merge 重放不了。请把历史整理成线性的，或者提交完之后再跟进。",
            )
        } else {
            e
        }
    })
}

/// 重放时按 commit 给出的两组路径规则，见 [`ReplayOpts::superseded`] 与 [`ReplayOpts::resolved`]。
#[derive(Clone, Copy)]
struct Rules<'a> {
    superseded: &'a dyn Fn(&ReplayCommit) -> BTreeSet<String>,
    resolved: &'a dyn Fn(&ReplayCommit) -> BTreeMap<String, Resolution>,
}

/// F2：先试「已全部提交」捷径（不要求线性），否则线性检查后逐个重放。
fn replay_branch(
    repo: &str,
    scope: &str,
    head: &str,
    new: &str,
    commits: &[ReplayCommit],
    rules: Rules,
    memo: &mut BTreeMap<String, String>,
) -> Result<Replayed> {
    let Rules {
        superseded,
        resolved,
    } = rules;
    if all_committed(repo, scope, head, new)? {
        return Ok(Replayed::Moved {
            tip: new.to_string(),
            dropped: commits.iter().map(|c| c.oid.clone()).collect(),
            rewritten: Vec::new(),
            resolved: Vec::new(),
        });
    }
    require_linear(repo, scope, head)?;
    let opts = ReplayOpts {
        drop_empty: true,
        superseded,
        resolved,
        codes: FOLLOW_CODES,
    };
    Ok(match replay_onto(repo, new, commits, &opts, memo)? {
        ReplayOutcome::Done {
            tip,
            dropped,
            rewritten,
            resolved,
            ..
        } => Replayed::Moved {
            tip,
            dropped,
            rewritten,
            resolved,
        },
        ReplayOutcome::Conflict {
            at,
            files,
            tree,
            stages,
        } => Replayed::Conflict {
            at,
            files,
            tree,
            stages,
        },
    })
}

/// 一条分支的逐个重放，带两端判定（[`replay_with_two_end`]）。
struct TwoEndCtx<'a> {
    branch: &'a str,
    scope: &'a str,
    head: &'a str,
    new_base: &'a str,
    commits: &'a [ReplayCommit],
}

/// 档 1 换掉的路径：原 commit → 路径。
type TwoEnd = BTreeMap<String, BTreeSet<String>>;

/// 逐个重放；冲突时对冲突文件做两端判定（档 1，[`crate::engine::svn_follow_two_end`]），认出的文件
/// 换成 SVN 版本再重放一遍，直到不冲突、或者冲突文件里认不出新的为止。每一轮至少多认出一个文件，文件数
/// 有限，一定会停。
///
/// 第一遍不冲突就原样返回，和没有这一层时逐字节相同。判定出错只记日志，照旧冲突。
///
/// # memo
///
/// 档 1 只换不与其他本地分支共享的提交，共享的那一段 memo 不受影响。不共享的提交从第一个被换的起，
/// 上一遍的重放结果都作废（换了内容、或者父提交变了），从 memo 里去掉再重放：留着的话
/// [`replay_onto`] 会拿旧结果接在新链上，报「不接在当前的重放链上」。
fn replay_with_two_end(
    repo: &str,
    ctx: &TwoEndCtx,
    base: &dyn Fn(&ReplayCommit) -> BTreeSet<String>,
    memo: &mut BTreeMap<String, String>,
) -> Result<(Replayed, TwoEnd)> {
    let mut extra: TwoEnd = BTreeMap::new();
    loop {
        let sup = |c: &ReplayCommit| -> BTreeSet<String> {
            let mut p = base(c);
            p.extend(extra.get(&c.oid).into_iter().flatten().cloned());
            p
        };
        let replayed = replay_branch(
            repo,
            ctx.scope,
            ctx.head,
            ctx.new_base,
            ctx.commits,
            Rules {
                superseded: &sup,
                resolved: &no_resolved,
            },
            memo,
        )?;
        let Replayed::Conflict { files, .. } = &replayed else {
            return Ok((replayed, extra));
        };
        if fault::two_end_off() {
            return Ok((replayed, extra));
        }
        let mut grew = false;
        for (oid, paths) in two_end_paths(repo, ctx, files) {
            let e = extra.entry(oid).or_default();
            for p in paths {
                grew |= e.insert(p);
            }
        }
        if !grew {
            return Ok((replayed, extra));
        }
        if let Some(first) = ctx.commits.iter().position(|c| extra.contains_key(&c.oid)) {
            for c in &ctx.commits[first..] {
                memo.remove(&c.oid);
            }
        }
    }
}

/// [`replay_with_two_end`] 的一轮判定。判定出错不连累跟进：记日志，当作一个都没认出。
fn two_end_paths(repo: &str, ctx: &TwoEndCtx, files: &[String]) -> TwoEnd {
    let Some(shared_upto) = shared_with_others(repo, ctx.branch, ctx.commits) else {
        return BTreeMap::new();
    };
    let b = crate::engine::svn_follow_two_end::TwoEndBranch {
        scope: ctx.scope,
        tip: ctx.head,
        new_base: ctx.new_base,
        commits: ctx.commits,
        shared_upto,
        codes: &FOLLOW_CODES,
    };
    match crate::engine::svn_follow_two_end::tier_one(repo, &b, files) {
        Ok(found) => {
            let paths: BTreeSet<&String> = found.values().flatten().collect();
            for p in paths {
                log::info!(
                    "两端判定：{} 上 {p} 的净改动已经全部在 SVN 上，改过它的提交换成 SVN 版本",
                    ctx.branch
                );
            }
            found
        }
        Err(e) => {
            log::warn!("两端判定出错，照旧冲突：{}", e.message);
            BTreeMap::new()
        }
    }
}

/// 档 1 换掉的文件记进报告（按路径去重、排序）。
fn add_two_end(report: &mut FollowReport, two_end: &TwoEnd) {
    let mut all: BTreeSet<String> = report.two_end.iter().cloned().collect();
    all.extend(two_end.values().flatten().cloned());
    report.two_end = all.into_iter().collect();
}

struct LocalBranch {
    name: String,
    oid: String,
    upstream: bool,
}

fn local_branches(repo: &str) -> Result<Vec<LocalBranch>> {
    crate::engine::git_read::or_cli(
        "列本地分支",
        || {
            Ok(crate::engine::git_read::local_branches(repo)?
                .into_iter()
                .map(|(name, oid, upstream)| LocalBranch {
                    name,
                    oid,
                    upstream,
                })
                .collect())
        },
        || local_branches_by_cli(repo),
    )
}

fn local_branches_by_cli(repo: &str) -> Result<Vec<LocalBranch>> {
    let out = run_git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(upstream)",
            "refs/heads/",
        ],
    )?;
    let mut list = Vec::new();
    for line in out.lines() {
        // ref 名不能含空格；没有 upstream 时第三列是空串
        let mut f = line.split(' ');
        let (Some(name), Some(oid)) = (f.next(), f.next()) else {
            continue;
        };
        let Some(name) = name.strip_prefix("refs/heads/") else {
            continue;
        };
        list.push(LocalBranch {
            name: name.to_string(),
            oid: oid.to_string(),
            upstream: f.next().is_some_and(|u| !u.is_empty()),
        });
    }
    Ok(list)
}

/// 落后基线的本地分支（分析 §6.11.3）：含更早的基线、不含当前 `svn/base`。分支列表据此打标记，
/// 切过去时确认。没有基线时是空列表。
///
/// 判据是「与 `svn/base` 有共同祖先，且分叉点不是它自己」：基线是一条链，共同祖先之下一定有更早
/// 的基线。**比 `head_behind_base` 宽：** 分叉点可以是交付 commit（它不是基线 commit，但底下有），
/// 这种分支确实落后，手动跟进会以 `svn_follow_branch_unrelated` 拒绝，用户至少在切过去之前
/// 知道它不在新内容上。历史无关的分支不含任何基线，不算。
///
/// 走 libgit2：每次 `repo-changed` 都要跑，分支一多，逐条起 `git merge-base` 进程扛不住。
pub fn branches_behind(repo: &str) -> Result<Vec<String>> {
    let git = Repository::open(repo)?;
    let spec = format!("refs/heads/{BASELINE_BRANCH}^{{commit}}");
    let Ok(base) = git.revparse_single(&spec) else {
        return Ok(Vec::new());
    };
    let base = base.id();
    let mut behind = Vec::new();
    for branch in crate::engine::refs::branches(&git, Some(BranchType::Local))? {
        // 名字不是 UTF-8 的分支传不到前端，也就标不上
        let Some(name) = branch.name()?.map(str::to_string) else {
            continue;
        };
        let tip = branch.get().peel_to_commit()?.id();
        if matches!(git.merge_base(tip, base), Ok(fork) if fork != base) {
            behind.push(name);
        }
    }
    Ok(behind)
}

/// 所有 worktree 的 HEAD 指着的分支（含主工作区）。
fn worktree_heads(repo: &str) -> Result<BTreeSet<String>> {
    crate::engine::git_read::or_cli(
        "列 worktree 的分支",
        || crate::engine::git_read::worktree_branches(repo),
        || {
            Ok(run_git(repo, &["worktree", "list", "--porcelain"])?
                .lines()
                .filter_map(|l| l.strip_prefix("branch refs/heads/"))
                .map(str::to_string)
                .collect())
        },
    )
}

/// §6.11.3 的「旧基线」：这次发布之前的 `svn/base`。
///
/// 不能拿当前分支的 merge-base 代替：当前分支落后时它比旧基线更早，范围就把只含更早基线的分支
/// 也圈进来了。分支跟进入口上基线早就发布了，被中断的那次跟进的旧基线是它的父提交（交付录的
/// 基线父提交是交付 commit，这时只会少移动，多留下的分支照样标「落后基线」）。
fn previous_baseline(repo: &str, old_base: &str, new_base: &str) -> Result<Option<String>> {
    if old_base != new_base {
        return Ok(Some(old_base.to_string()));
    }
    crate::engine::git_read::resolve(repo, &format!("{new_base}^1^{{commit}}"))
}

/// 提交时 Check-commit 对各个 hunk 的结论。
#[derive(Clone, Copy)]
struct HookVerdicts<'a> {
    /// 用户在 TortoiseSVN 提交框里看过警告、仍然提交了的。
    acknowledged: &'a BTreeSet<WarnedHunk>,
    /// 钩子认定不是泄漏的（抵消掉的 Local-Only Revert）。
    cleared: &'a BTreeSet<WarnedHunk>,
}

/// 把泄漏按 hunk 拆成（不知情的，看过警告的）；钩子认定不是泄漏的直接去掉。一个 hunk 算看过，要求 `(commit, path, old_start,
/// lines)` 与某条 Check-commit 警告完全相同（设计 `2026-11-16-tsvn-acknowledged-leaks.md` §5.2 第 2、3
/// 条）：commit 重写过（OID 变了）、或者同一个文件里另有没警告过的 hunk，那一处照旧算泄漏。
fn split_acknowledged(leaks: Vec<Leak>, hooks: HookVerdicts) -> (Vec<Leak>, Vec<Leak>) {
    if hooks.acknowledged.is_empty() && hooks.cleared.is_empty() {
        return (leaks, Vec::new());
    }
    let mut unknown = Vec::new();
    let mut known = Vec::new();
    for l in leaks {
        let key = |h: &HunkLeak| WarnedHunk {
            commit: l.commit.clone(),
            path: l.path.clone(),
            old_start: h.old_start,
            lines: h.lines,
        };
        let (seen, unseen): (Vec<_>, Vec<_>) = l
            .hunks
            .iter()
            .filter(|h| !hooks.cleared.contains(&key(h)))
            .cloned()
            .partition(|h| hooks.acknowledged.contains(&key(h)));
        for (hunks, out) in [(unseen, &mut unknown), (seen, &mut known)] {
            if !hunks.is_empty() {
                out.push(Leak { hunks, ..l.clone() });
            }
        }
    }
    (unknown, known)
}

struct OthersCtx<'a> {
    current: &'a str,
    /// `None`：基线没有父提交，也就没有「旧基线」，没有要动的分支。
    prev_base: Option<&'a str>,
    new_base: &'a str,
    paths: &'a BTreeSet<String>,
    /// F2 ①。6.10 的快照规则按各分支自己的基线算，见 `snapshot`。
    superseded: &'a dyn Fn(&ReplayCommit) -> BTreeSet<String>,
    snapshot: &'a SnapshotRule<'a>,
    who: &'a Who,
}

/// 其他分支（分析 §6.11.3）。范围是包含旧基线的本地分支；跳过当前分支、任何 worktree 里是
/// HEAD 的、配置了 upstream 的。动不了的进 `behind_branches`，**不阻断当前分支**：一条有冲突
/// 的旧实验分支不该让跟进永远失败。
fn plan_others(
    repo: &str,
    ctx: &OthersCtx,
    memo: &mut BTreeMap<String, String>,
    report: &mut FollowReport,
) -> Result<Vec<BranchMove>> {
    let Some(prev_base) = ctx.prev_base else {
        return Ok(Vec::new());
    };
    let busy = worktree_heads(repo)?;
    let mut moves = Vec::new();
    for b in local_branches(repo)? {
        if b.name == ctx.current
            || b.name == BASELINE_BRANCH
            || b.upstream
            || busy.contains(&b.name)
            // 基于更早基线的本来就落后，切换时再处理（§6.11.3）
            || !is_ancestor(repo, prev_base, &b.oid)?
            // 分支跟进入口上它可能已经在 NEW 上了
            || is_ancestor(repo, ctx.new_base, &b.oid)?
        {
            continue;
        }
        match plan_other(repo, ctx, &b, memo, report) {
            Ok(Ok(new)) => moves.push(BranchMove {
                branch: b.name,
                old: b.oid,
                new,
            }),
            Ok(Err(reason)) => report.behind_branches.push((b.name, reason)),
            // 这条分支的事，不是这次跟进的事
            Err(e) => report.behind_branches.push((b.name, e.message)),
        }
    }
    Ok(moves)
}

/// 一条其他分支：`Ok(新 tip)` 或者 `Err(不移动的原因)`。
fn plan_other(
    repo: &str,
    ctx: &OthersCtx,
    b: &LocalBranch,
    memo: &mut BTreeMap<String, String>,
    report: &mut FollowReport,
) -> Result<std::result::Result<String, String>> {
    let own = branch_baseline(repo, &b.oid, ctx.new_base)?;
    let commits = commits_between(repo, &own, &b.oid, &FOLLOW_CODES)?;
    let (leaks, acknowledged) =
        ctx.who
            .branch_leaks(repo, &b.name, &own, &commits, ctx.paths, ctx.new_base)?;
    // 看过警告的也照旧不移动：本期不处理其他分支的落后基线（设计 §2.2）。拆开只是为了它不挡住当前
    // 分支的自动跟进——同一个 commit（OID 相同）在当前分支上已经算确认了
    if !leaks.is_empty() || !acknowledged.is_empty() {
        report.leaks.extend(leaks);
        report.acknowledged_leaks.extend(acknowledged);
        return Ok(Err(
            "分支上的 Local-Only 补丁里有改动已经或可能出现在 SVN 上，不自动移动".to_string(),
        ));
    }
    let sup = |c: &ReplayCommit| -> BTreeSet<String> {
        let mut p = (ctx.superseded)(c);
        p.extend(ctx.snapshot.paths(&own, c));
        p
    };
    // 其他分支不用磁盘内容：磁盘只属于当前分支（设计 2026-11-25 §11 第 2 条）。两端判定照样做，
    // 按这条分支自己的基线与顶端算
    let replayed = replay_with_two_end(
        repo,
        &TwoEndCtx {
            branch: &b.name,
            scope: &own,
            head: &b.oid,
            new_base: ctx.new_base,
            commits: &commits,
        },
        &sup,
        memo,
    );
    match replayed {
        Ok((
            Replayed::Moved {
                tip,
                dropped,
                rewritten,
                ..
            },
            two_end,
        )) => {
            for d in dropped {
                if !report.dropped.contains(&d) {
                    report.dropped.push(d);
                }
            }
            let own_rule = |c: &ReplayCommit| -> BTreeSet<String> {
                let mut p = (ctx.superseded)(c);
                p.extend(two_end.get(&c.oid).into_iter().flatten().cloned());
                p
            };
            add_two_end(report, &two_end);
            let (snap, own_rewritten) =
                split_snapshot(rewritten, &commits, &own_rule, ctx.snapshot, &own);
            for r in own_rewritten {
                if !report.rewritten.contains(&r) {
                    report.rewritten.push(r);
                }
            }
            for r in snap {
                if !report.snapshot.contains(&r) {
                    report.snapshot.push(r);
                }
            }
            note_subjects(report, &commits);
            Ok(Ok(tip))
        }
        Ok((Replayed::Conflict { at, files, .. }, _)) => Ok(Err(format!(
            "重放 {} 时冲突：{}",
            short(&at),
            files.join("、")
        ))),
        Err(e) if e.code == "svn_follow_merge_in_range" => Ok(Err(
            "分支上有 merge commit，而且内容还没有全部提交到 SVN".to_string(),
        )),
        Err(e) => Err(e),
    }
}

/// 基线 commit 的说明（分析 §6.10）：哪些 revision、谁的。在 git 历史里也分得清别人的改动。
///
/// ```text
/// 跟进 r1245–r1250：A、B；自己的提交 r1248
/// r1245 A：3 个文件
/// r1248 me：1 个文件
/// ```
fn summary_lines(changes: &[ExternalChange], removed: usize, me: Option<&str>) -> Vec<String> {
    let mut by_rev: BTreeMap<u64, (BTreeSet<&str>, usize)> = BTreeMap::new();
    for c in changes {
        let who = match c.author.as_deref() {
            Some(a) if !a.is_empty() => a,
            _ => "（匿名）",
        };
        let e = by_rev.entry(c.rev).or_default();
        e.0.insert(who);
        e.1 += 1;
    }
    let mut lines = Vec::new();
    if let (Some(first), Some(last)) = (by_rev.keys().next(), by_rev.keys().next_back()) {
        let span = if first == last {
            format!("r{first}")
        } else {
            format!("r{first}–r{last}")
        };
        let others: BTreeSet<&str> = by_rev
            .values()
            .flat_map(|(who, _)| who.iter().copied())
            .filter(|w| Some(*w) != me)
            .collect();
        let mine: Vec<String> = by_rev
            .iter()
            .filter(|(_, (who, _))| me.is_some_and(|m| who.contains(m)))
            .map(|(r, _)| format!("r{r}"))
            .collect();
        let mut parts = Vec::new();
        if !others.is_empty() {
            parts.push(capped(others.iter().map(|s| s.to_string()).collect(), "人"));
        }
        if !mine.is_empty() {
            parts.push(format!("自己的提交 {}", capped(mine, "个")));
        }
        lines.push(format!("跟进 {span}：{}", parts.join("；")));
        for (rev, (who, n)) in by_rev.iter().take(SUMMARY_REVISIONS) {
            let who: Vec<&str> = who.iter().copied().collect();
            lines.push(format!("r{rev} {}：{n} 个文件", who.join("、")));
        }
        if by_rev.len() > SUMMARY_REVISIONS {
            lines.push(format!(
                "（另有 {} 个 revision 未列出）",
                by_rev.len() - SUMMARY_REVISIONS
            ));
        }
    }
    if removed > 0 {
        lines.push(format!("{removed} 个文件已从 SVN 删除"));
    }
    lines
}

/// 冲突的文件，带上 SVN 上最后改它的 revision 与作者（读得到时）：`Code/A.cs（r40117 frank）`。
/// SVN 上删掉了的标成「SVN 上已删除」，不然看着像一个没有任何信息的文件名（独立 review）。
/// 托盘那句的文件名。与横幅（前端 `describeAutoFollowConflict`）同一套说法：我自己也提交过时点出来，
/// 否则只写最后改它的同事，冲突来自自己的提交也像是同事的（2026-11-30 使用报告）。
fn conflict_names(m: &ManualNeeded, who: &Who) -> Vec<String> {
    m.files
        .iter()
        .map(|f| {
            let mine = my_commit_rev(who, f);
            let Some(d) = m.details.iter().find(|d| &d.path == f) else {
                return f.clone();
            };
            let last = match (d.svn_removed, d.svn_rev, d.svn_author.as_deref()) {
                (true, _, _) => return format!("{f}（SVN 上已删除）"),
                (false, Some(r), Some(a)) => Some(format!("r{r} {a}")),
                (false, Some(r), None) => Some(format!("r{r}")),
                (false, None, _) => None,
            };
            match (last, mine) {
                (Some(l), Some(m)) if d.svn_rev == Some(m) => format!("{f}（{l}，你自己的提交）"),
                (Some(l), Some(m)) => format!("{f}（{l}，你自己在 r{m} 也提交过它）"),
                (Some(l), None) => format!("{f}（{l}）"),
                (None, Some(m)) => format!("{f}（你自己在 r{m} 提交过它）"),
                (None, None) => f.clone(),
            }
        })
        .collect()
}

/// 本机钩子事件里我提交过 `path` 的最新 revision。收件箱里的事件都晚于上一次完整跟进（收尾时清掉），
/// 说的就是这次重放的那一段。
fn my_commit_rev(who: &Who, path: &str) -> Option<u64> {
    who.events.as_ref().and_then(|e| {
        e.commits
            .iter()
            .filter(|c| c.paths.contains(path))
            .map(|c| c.revision)
            .max()
    })
}

/// 条件 7 的冲突文件，给横幅单独列一组。不是重放冲突（或磁盘是旧内容，那是另一条原因）时 `None`。
fn auto_conflict(plan: &Plan) -> Option<AutoConflict> {
    let Target::Conflict(m) = &plan.target else {
        return None;
    };
    if m.stale_disk {
        return None;
    }
    let files = m
        .files
        .iter()
        .map(|f| {
            let d = m.details.iter().find(|d| &d.path == f);
            AutoConflictFile {
                path: f.clone(),
                rev: d.and_then(|d| d.svn_rev),
                author: d.and_then(|d| d.svn_author.clone()),
                svn_removed: d.is_some_and(|d| d.svn_removed),
                mine_rev: my_commit_rev(&plan.who, f),
            }
        })
        .collect();
    Some(AutoConflict {
        files,
        lagging: plan.lagging,
    })
}

fn capped(items: Vec<String>, unit: &str) -> String {
    let total = items.len();
    let shown = items
        .into_iter()
        .take(SUMMARY_NAMES)
        .collect::<Vec<_>>()
        .join("、");
    if total > SUMMARY_NAMES {
        format!("{shown} 等 {total} {unit}")
    } else {
        shown
    }
}

// —— 发布阶段 ——

/// [`still_valid`] 的结论。
enum Recheck {
    /// 准备之后仓库变了，调用方释放锁回到 F1（最多一次）。
    Changed,
    /// 没变。`nodes` 是 R3c 此刻读到的工作副本节点，发布之后拿来判定（[`sync_after`]）；没有录制
    /// （分支跟进入口）时不重读，为 `None`。
    Valid { nodes: Option<Vec<NodeStatus>> },
}

/// F4 锁内复核。
fn still_valid(repo: &str, plan: &Plan) -> Result<Recheck> {
    if svn_journal::read(repo)?.is_some() {
        return Err(GitError::new(
            "svn_follow_unfinished",
            "准备跟进期间有另一次同步留下了记录。请先在顶部横幅上处理，再跟进。",
        ));
    }
    check_git_idle(repo, "svn_follow_git_busy", "跟进")?;
    require_index_free(repo)?;
    if current_branch(repo)?.as_deref() != Some(plan.branch.as_str())
        || rev_parse(repo, "HEAD")? != plan.old_head
        || rev_parse(repo, &format!("refs/heads/{BASELINE_BRANCH}"))? != plan.old_base
    {
        return Ok(Recheck::Changed);
    }
    for m in &plan.others {
        if ref_oid(repo, &m.branch)?.as_deref() != Some(m.old.as_str()) {
            return Ok(Recheck::Changed);
        }
    }
    // 用磁盘内容替换的文件：准备之后磁盘又变了，提交里写的就是旧的那一份。重来一次按新内容重判
    // （设计 2026-11-25 §11 第 6 条）。改了不会丢东西（工作区不写），只是提交与用户看到的对不上
    if !plan.disk_used.is_empty() && !disk_unchanged(repo, &plan.disk_used) {
        return Ok(Recheck::Changed);
    }
    let Some(map) = &plan.recorded else {
        return Ok(Recheck::Valid { nodes: None });
    };
    // 跟进的 R3c 就在这里（录制里那一次不做，见 `svn_init::RecordMode::Follow`）：从录制读节点
    // 状态到现在，中间隔着取服务器内容、体检和重放。按同一规则重算，算不出来也是被改了。
    // **不能删，也不能挪到锁外**：换成 BASE 的那批文件体检不比，只有这次重读拦得住录制期间的
    // 外部提交。
    // 必须读此刻的工作副本：先把外层的扫描缓存拿开（现在的调用方都不在范围里，这是防着以后
    // 有人把整次跟进包进一个范围），再开一个只包住这次重读的范围，让找 external 与读节点
    // revision 共用一遍扫描
    //
    // 先直接读 wc.db（计划 2026-11-30-follow-record-speedup.md §4.3）：这份节点只给映射与发布后的判定用，
    // 两者都不需要「文件改没改」，wc.db 里的节点记录就够，省一遍全量 `svn status`（现场 2.2 s），持锁时间
    // 同样缩短。认不出的形态（冲突、move、替换、switch、写锁……）整次退回原来的 svn 路径，结论与原来相同。
    // 只含被忽略条目的受控目录先问 svn 确认（计划 2026-12-02-follow-speedup-2.md §3.1：现场每次都因为
    // 一个只放着被忽略文件的目录整次退回）
    let cfg = read_config(repo)?;
    let only_ignored = |dirs: &[String]| crate::engine::svn_nodes::only_ignored_below(repo, dirs);
    let nodes = bypass_scan_cache(|| {
        match crate::engine::svn_wcdb::node_statuses_confirming(repo, &cfg.whitelist, &only_ignored)
        {
            Ok(nodes) => Ok(nodes),
            Err(why) => {
                log::info!("发布前复核读不了 wc.db，改用 svn status：{why}");
                with_scan_cache(|| {
                    let wcs = enumerate_wcs(repo, &cfg.whitelist)?;
                    read_node_status(repo, &cfg.whitelist, &wcs)
                })
            }
        }
    })?;
    let files = tree_files(repo, &plan.new_base)?;
    let same = matches!(
        compute_map(&map.repos_root, &map.uuid, &files, &nodes, map.gone.clone()),
        Ok(again) if again == *map
    );
    // 映射只按录好的文件清单重算，清单外录制之后才提交的文件看不到（2026-12-09 现场 r40269：基线发布时
    // 缺它，下一次跟进与分支上的同一个文件撞成 add/add）
    let appeared = plan
        .rec
        .as_ref()
        .map(|r| committed_after_recording(repo, &r.nodes, &nodes))
        .unwrap_or_default();
    if !appeared.is_empty() {
        log::info!(
            "发布前复核：录制之后又提交了 {} 个文件（{}），重新准备",
            appeared.len(),
            appeared.join("、")
        );
    }
    Ok(if same && appeared.is_empty() {
        Recheck::Valid { nodes: Some(nodes) }
    } else {
        Recheck::Changed
    })
}

/// 录制时还不是「已提交的版本化文件」、此刻是了的路径（[`still_valid`]）。
///
/// 两边用同一个判法：录制读的是 `svn status`，里面有未版本控制的条目，此刻读的可能是 wc.db，没有。
/// 只比路径的话，录制时还是 `?` 的文件提交之后路径不变，就漏了（现场两个新文件提交前都在磁盘上）。
///
/// 只认带服务器 revision、有最后修改 revision 的文件：`svn add` 了还没提交的、未版本控制的、被忽略的
/// 都不是 SVN 内容，算进来会让构建产物把自动跟进一直卡在「仓库在变」。目录不算：两条读法给目录的形状
/// 不完全一样（`svn_wcdb::node_statuses` 的说明），新目录里的文件会被算到。
fn committed_after_recording(
    repo: &str,
    recorded: &[NodeStatus],
    now: &[NodeStatus],
) -> Vec<String> {
    let committed = |n: &NodeStatus| {
        n.node_rev.is_some()
            && n.commit_rev.is_some()
            && !n.copied
            && !matches!(
                n.item.as_str(),
                "added" | "replaced" | "unversioned" | "ignored" | "external"
            )
    };
    let before: BTreeSet<&str> = recorded
        .iter()
        .filter(|n| committed(n))
        .map(|n| n.path.as_str())
        .collect();
    now.iter()
        .filter(|n| committed(n) && !before.contains(n.path.as_str()))
        .filter(|n| Path::new(repo).join(&n.path).is_file())
        .map(|n| n.path.clone())
        .collect()
}

/// 跟进发布之后的判定，随结局带回前端，前端不再为它扫一遍 `svn status`（2026-11-24 分析方案 4）。
///
/// `head` 是判定**之前**读的：前端把它记成「按它校验过的 HEAD」，之后 HEAD 再变的事件照常触发校验。
/// 前端在命令返回之后再读的话，中间被外部工具切了分支，就会把没校验过的 HEAD 记成校验过。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncAfterFollow {
    pub status: SyncStatus,
    pub head: RepoInfo,
}

/// `svn_follow` / `svn_follow_auto` 返回给前端的：结局本身，外加 [`SyncAfterFollow`]。
///
/// 结局摊平在同一层（`flatten`），JSON 仍是 `{ kind, report, ... }`，只多一个可选的 `sync`：
/// 前端读结局的地方一处都不用改。没有判定时不发这个字段。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Followed<T> {
    #[serde(flatten)]
    pub outcome: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<SyncAfterFollow>,
}

impl<T> From<(T, Option<SyncAfterFollow>)> for Followed<T> {
    fn from((outcome, sync): (T, Option<SyncAfterFollow>)) -> Self {
        Followed { outcome, sync }
    }
}

/// 按 R3c 读到的节点算发布之后的判定。调用方持同步锁，基线与分支都已落定。
///
/// 只是提速：没有节点（分支跟进入口）或者算出错都返回 `None`，前端照原来自己读。
fn sync_after(repo: &str, nodes: Option<&[NodeStatus]>) -> Option<SyncAfterFollow> {
    let nodes = nodes?;
    let carried = crate::engine::repo::open(repo).and_then(|head| {
        Ok(SyncAfterFollow {
            status: judge_nodes(repo, nodes)?,
            head,
        })
    });
    match carried {
        Ok(s) => Some(s),
        Err(e) => {
            log::info!("跟进之后的判定没算成，由前端照常读：{}", e.message);
            None
        }
    }
}

/// 这些文件磁盘上的 blob（按 `git add` 的过滤规则）仍是准备时算的那个。文件没了、算不出来都算变了。
fn disk_unchanged(repo: &str, used: &BTreeMap<String, String>) -> bool {
    if used.keys().any(|p| {
        !Path::new(repo)
            .join(p)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
    }) {
        return false;
    }
    let input: String = used.keys().map(|p| format!("{p}\n")).collect();
    let Ok(out) = run_git_stdin(repo, &["hash-object", "--stdin-paths"], input.as_bytes()) else {
        return false;
    };
    let now: Vec<&str> = out.lines().map(str::trim).collect();
    now.len() == used.len() && used.values().zip(now).all(|(a, b)| a == b)
}

/// F4（写 journal）与 F5、F6。调用方持同步锁。走到这里之后失败都是 `Err`，除非基线还没动。
fn publish(repo: &str, opid: &str, plan: Plan) -> Result<FollowOutcome> {
    let Plan {
        branch,
        old_head,
        old_base,
        new_base,
        target,
        others,
        report,
        who,
        head_read_ms,
        disk_used,
        ..
    } = plan;
    let tip = match &target {
        Target::Tip(t) => Some(t.clone()),
        Target::Conflict { .. } => None,
    };
    let first = if old_base == new_base {
        FollowStep::PrepareIndex
    } else {
        FollowStep::Baseline
    };
    let mut j = publishing_journal(
        opid,
        Moves {
            branch: &branch,
            old_head: &old_head,
            old_base: &old_base,
            new_base: &new_base,
            tip: tip.clone(),
            head_read_ms: disk_used.is_empty().then_some(head_read_ms),
        },
        others,
        report,
        first,
    );
    if let Err(e) = svn_journal::write(repo, &j) {
        return Ok(refused(e));
    }
    fault::reach(fault::Point::Journaled, None);

    // ① 基线。失败时什么都没动，它是最先做的一步
    if old_base != new_base {
        if let Err(e) = move_baseline_ref(repo, &new_base, Some(&old_base)) {
            svn_journal::remove(repo)?;
            return Ok(refused(e));
        }
    }
    fault::reach(fault::Point::BaseMoved, None);

    let Some(tip) = tip else {
        // 当前分支冲突：只发布基线，等用户手动跟进。快照留着，这条分支还没跟上
        svn_journal::remove(repo)?;
        return Ok(match target {
            Target::Conflict(m) => {
                svn_follow_superseded::save(repo, &branch, &old_head, &new_base, &m.superseded);
                needs_manual(&m)
            }
            Target::Tip(_) => unreachable!("tip 取自 target"),
        });
    };

    // ② 拼索引
    advance(repo, &mut j, FollowStep::PrepareIndex)?;
    fault::reach(fault::Point::BeforePrepare, None);
    let heads = (old_head.as_str(), tip.as_str());
    let prepared = match compose_index(repo, opid, &mut j, &who, heads, FollowStep::MoveBranch) {
        Ok(p) => p,
        Err(e) => {
            svn_journal::remove(repo)?;
            return Err(baseline_kept(e));
        }
    };
    swap_in(repo, &mut j, prepared, &branch, &old_head, &tip)
}

/// 发布要动的几个 ref 的旧值与新值，[`publishing_journal`] 的参数。
struct Moves<'a> {
    branch: &'a str,
    old_head: &'a str,
    old_base: &'a str,
    new_base: &'a str,
    tip: Option<String>,
    /// 见 `FollowSteps::head_read_ms`。用了磁盘内容时给 `None`：磁盘是准备途中读的，可能晚于读 HEAD。
    head_read_ms: Option<i64>,
}

/// 发布用的 journal，步骤从 `first` 开始。
fn publishing_journal(
    opid: &str,
    m: Moves<'_>,
    others: Vec<BranchMove>,
    report: FollowReport,
    first: FollowStep,
) -> Journal {
    Journal {
        opid: opid.to_string(),
        flow: Flow::Follow,
        phase: Phase::FollowPublishing,
        started_at: now_secs(),
        orig_branch: Some(m.branch.to_string()),
        orig_head: Some(m.old_head.to_string()),
        baseline_oid_before: Some(m.old_base.to_string()),
        new_baseline_oid: Some(m.new_base.to_string()),
        follow_steps: Some(FollowSteps {
            step: first,
            new_tip: m.tip,
            others,
            index_blob: None,
            index_stages: None,
            lock_created: false,
            head_read_ms: m.head_read_ms,
            report,
        }),
        ..Default::default()
    }
}

/// 拼索引（OLD → NEW_TIP），留在 `.git/index.lock` 里，并把指纹记进 journal、步骤推进到 `next`
/// （见 [`record_prepared`]）。失败时锁已删，journal 由调用方处理。
fn compose_index(
    repo: &str,
    opid: &str,
    j: &mut Journal,
    who: &Who,
    (old_head, tip): (&str, &str),
    next: FollowStep,
) -> Result<PreparedIndex> {
    // 暂存 blob 要在持索引锁之后读（facts 只在 prepare_index 持锁时调用），否则外部一次 add
    // 能让这里读到的与拼索引看到的不是同一份。交集为空时一次都不用读
    let staged = OnceCell::new();
    let facts = |p: &str| who.facts(p, staged.get_or_init(|| staged_blobs(repo)).as_ref());
    // 建好锁立刻记下来：恢复时只有这个记录能证明路径上的锁是我们的（Review 2 第 7 条）
    let mut on_locked = || -> Result<()> {
        steps_mut(j)?.lock_created = true;
        svn_journal::write(repo, j)?;
        fault::reach(fault::Point::IndexLocked, None);
        Ok(())
    };
    let mut prepared = prepare_index_with(repo, opid, old_head, tip, &facts, &mut on_locked)?;
    if let Err(e) = record_prepared(repo, j, &prepared, next) {
        prepared.abandon();
        return Err(e);
    }
    fault::reach(fault::Point::IndexPrepared, Some(&mut prepared));
    Ok(prepared)
}

/// ③–⑤：核对 HEAD → CAS 当前分支 → 再核对 HEAD → 换入索引 → 其他分支与 F6。基线此时已发布。
fn swap_in(
    repo: &str,
    j: &mut Journal,
    mut prepared: PreparedIndex,
    branch: &str,
    old_head: &str,
    tip: &str,
) -> Result<FollowOutcome> {
    // ③ 核对 HEAD → CAS 当前分支 → 再核对 HEAD
    if !head_on(repo, branch) {
        return Err(back_out(repo, j, prepared, false, head_moved(branch)));
    }
    fault::reach(fault::Point::HeadChecked, Some(&mut prepared));
    if let Err(e) = move_branch(repo, branch, tip, old_head) {
        return Err(back_out(repo, j, prepared, false, branch_moved(branch, &e)));
    }
    fault::reach(fault::Point::BranchMoved, Some(&mut prepared));
    // checkout -b 绕得过 index.lock（W23）。落在这里时新分支建在 NEW_TIP 上，拼好的索引对得上它，
    // 往前走；只有 HEAD 不在 NEW_TIP 上（CAS 之前切走的、symbolic-ref 指到别处的），换入才是错的
    if !head_at(repo, tip) {
        return Err(back_out(repo, j, prepared, true, head_moved(branch)));
    }

    // ④ 换入索引
    if let Err(e) = advance(repo, j, FollowStep::SwapIndex) {
        return Err(back_out(repo, j, prepared, true, e));
    }
    fault::reach(fault::Point::BeforeSwap, Some(&mut prepared));
    if let Err(e) = prepared.commit() {
        return Err(back_out(repo, j, prepared, true, e));
    }
    fault::reach(fault::Point::IndexSwapped, None);

    // ⑤ 其他分支 + F6
    advance(repo, j, FollowStep::MoveOthers)?;
    finish(repo, j)
}

fn steps(j: &Journal) -> Result<&FollowSteps> {
    j.follow_steps.as_ref().ok_or_else(corrupt_steps)
}

fn steps_mut(j: &mut Journal) -> Result<&mut FollowSteps> {
    j.follow_steps.as_mut().ok_or_else(corrupt_steps)
}

fn corrupt_steps() -> GitError {
    GitError::new(
        "svn_journal_corrupt",
        "跟进记录缺 `followSteps`，不知道走到了哪一步。请联系开发者，不要删记录文件。",
    )
}

fn advance(repo: &str, j: &mut Journal, step: FollowStep) -> Result<()> {
    steps_mut(j)?.step = step;
    svn_journal::write(repo, j)
}

/// 记下拼好的索引的指纹与暂存报告，步骤推进到 `next`。之后崩溃时靠指纹认锁文件，报告也不会丢。
///
/// `next` 是 [`FollowStep::MoveBranch`] 的前提是基线已经发布：恢复走到这一步会把分支往前移。
/// 自动跟进在这里还没 CAS 基线，所以留在 [`FollowStep::PrepareIndex`]，发布基线之后再推进。
fn record_prepared(
    repo: &str,
    j: &mut Journal,
    prepared: &PreparedIndex,
    next: FollowStep,
) -> Result<()> {
    let lock = git_dir(repo)?.join("index.lock");
    let blob = blob_of(repo, &std::fs::read(lock)?)?;
    let work = prepared.lock_abs_path()?;
    // 指纹要与恢复时 `index_was_swapped` 用 `git ls-files --stage -z` 读真实索引得到的逐字节相同：
    // index_listing 与那条命令逐字节相同（`tests/git_read_follow.rs`），恢复那边照旧走 git
    let stages = crate::engine::svn_baseline::index_listing(
        repo,
        Path::new(&work),
        crate::engine::svn_baseline::ListAs::Stage,
    )?;
    let stages = blob_of(repo, stages.as_bytes())?;
    let s = steps_mut(j)?;
    s.index_blob = Some(blob);
    s.index_stages = Some(stages);
    s.report.stage = prepared.report.clone();
    s.report.pinned_ref = Some(prepared.pinned_ref().to_string());
    s.step = next;
    svn_journal::write(repo, j)
}

/// 这段字节的 blob OID（不写对象库）。`--no-filters`：比的是字节，不能过 autocrlf。
fn blob_of(repo: &str, bytes: &[u8]) -> Result<String> {
    crate::engine::git_read::or_cli(
        "算 blob OID",
        || crate::engine::git_read::blob_oid(repo, bytes),
        || {
            Ok(
                run_git_stdin(repo, &["hash-object", "--no-filters", "--stdin"], bytes)?
                    .trim()
                    .to_string(),
            )
        },
    )
}

fn head_on(repo: &str, branch: &str) -> bool {
    matches!(current_branch(repo), Ok(Some(b)) if b == branch)
}

fn head_at(repo: &str, tip: &str) -> bool {
    rev_parse(repo, "HEAD").is_ok_and(|h| h == tip)
}

/// `checkout -b` 在 CAS 之后把 HEAD 带走了：HEAD 在 NEW_TIP 上，却不在原来的分支上。新分支不归
/// 我们管，移不回去，所以这时不能回滚：放开索引锁就是 HEAD=新分支@NEW_TIP、索引是 OLD 内容。
fn head_left(repo: &str, branch: &str, tip: &str) -> bool {
    !head_on(repo, branch) && head_at(repo, tip)
}

/// CAS 移动一条分支。
fn move_branch(repo: &str, branch: &str, to: &str, from: &str) -> Result<()> {
    run_git(
        repo,
        &[
            "update-ref",
            "-m",
            "mygitclient: follow",
            &format!("refs/heads/{branch}"),
            to,
            from,
        ],
    )?;
    Ok(())
}

/// 分支现在的 OID；不存在时 `None`。
fn ref_oid(repo: &str, branch: &str) -> Result<Option<String>> {
    let (code, out) = run_git_code(
        repo,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )?;
    Ok((code == 0).then(|| out.trim().to_string()))
}

fn head_moved(branch: &str) -> GitError {
    GitError::new(
        "svn_follow_head_moved",
        format!("跟进期间 HEAD 被别的工具移走了，已经不在分支 `{branch}` 的新位置上。"),
    )
}

fn branch_moved(branch: &str, e: &GitError) -> GitError {
    GitError::new(
        "svn_follow_branch_moved",
        format!(
            "跟进期间分支 `{branch}` 被别的工具移动了，这里不覆盖。git 原话：{}",
            e.message.trim()
        ),
    )
}

fn baseline_kept(e: GitError) -> GitError {
    GitError::new(
        &e.code,
        format!(
            "{}\n\n基线保持在新的位置，分支和暂存区都没动。再点一次「跟进」会重新把分支跟上。",
            e.message
        ),
    )
}

/// 发布中途停下：**先把分支移回去，再放开索引锁**。顺序反过来就是外部 git 能提交的回退窗口。
/// `svn/base` 保持前进（它是真实的），由「分支跟进」入口接手。
fn back_out(
    repo: &str,
    j: &Journal,
    mut prepared: PreparedIndex,
    moved: bool,
    cause: GitError,
) -> GitError {
    if moved {
        if let (Some(branch), Some(tip)) = (
            j.orig_branch.as_deref(),
            j.follow_steps.as_ref().and_then(|s| s.new_tip.as_deref()),
        ) {
            if head_left(repo, branch, tip) {
                prepared.keep_lock_on_drop();
                return keep_for_continue(&cause);
            }
        }
        if let Some(stuck) = move_back_failed(repo, j) {
            // 分支还在新位置上又移不回去：宁可留着锁挡住外部 git，等「继续」补做
            prepared.keep_lock_on_drop();
            return GitError::new(
                &cause.code,
                format!(
                    "{}\n\n另外：把分支移回去也失败了（{stuck}）。索引锁和记录都留着，\
                     在顶部横幅上点「继续」补做。",
                    cause.message
                ),
            );
        }
    }
    prepared.abandon();
    if let Err(e) = svn_journal::remove(repo) {
        log::warn!("跟进记录删不掉：{}", e.message);
    }
    baseline_kept(cause)
}

/// HEAD 已经被带到 NEW_TIP 上的新分支、索引又没换成：只能留着锁和记录，等「继续」补做。
fn keep_for_continue(cause: &GitError) -> GitError {
    GitError::new(
        &cause.code,
        format!(
            "{}\n\n另外：HEAD 已被别的工具带到了新分支上，移不回去。索引锁和记录都留着，\
             等占用结束后在顶部横幅上点「继续」补做。",
            cause.message
        ),
    )
}

/// 把当前分支从 NEW_TIP CAS 回 OLD。移回去了、或者它已经不在 NEW_TIP 上了（外部移走的，不归
/// 我们管）返回 `None`；还在 NEW_TIP 上移不回去返回原因。
fn move_back_failed(repo: &str, j: &Journal) -> Option<String> {
    let fields = (|| {
        Ok::<_, GitError>((
            need(&j.orig_branch, "origBranch")?,
            need(&j.orig_head, "origHead")?,
            need(&steps(j)?.new_tip, "newTip")?,
        ))
    })();
    let (branch, old_head, new_tip) = match fields {
        Ok(f) => f,
        Err(e) => return Some(e.message),
    };
    let e = match move_branch(repo, &branch, &old_head, &new_tip) {
        Ok(()) => return None,
        Err(e) => e,
    };
    match ref_oid(repo, &branch) {
        Ok(Some(at)) if at == new_tip => Some(e.message),
        Err(re) => Some(re.message),
        Ok(_) => None,
    }
}

/// `commits` 里没有一个还在某条本地分支上。查不出来时当作还在（记录留着，靠 14 天上限清）。
fn no_branch_contains(repo: &str, commits: &[String]) -> bool {
    commits.iter().all(|c| {
        matches!(
            run_git(repo, &["for-each-ref", "--format=%(refname)", "--contains", c, "refs/heads/"]),
            Ok(out) if out.trim().is_empty()
        )
    })
}

/// CAS 其他分支与 F6。步骤全部幂等，重开时从头跑一遍。
fn finish(repo: &str, j: &mut Journal) -> Result<FollowOutcome> {
    let s = steps(j)?.clone();
    let mut report = s.report;
    // 分析 §6.5 想把这一步也放在 index.lock 里，发布顺序改了之后它在 rename 之后：这时外部可能
    // 刚检出某条分支，再查一遍，把窗口缩到一次 update-ref（日志 Task 10「遗留风险」）
    let busy = worktree_heads(repo)?;
    for m in &s.others {
        let at = ref_oid(repo, &m.branch)?;
        if at.as_deref() == Some(m.new.as_str()) {
            report.moved_branches.push(m.branch.clone());
        } else if at.as_deref() != Some(m.old.as_str()) {
            report
                .behind_branches
                .push((m.branch.clone(), "跟进期间这条分支被移动了".to_string()));
        } else if busy.contains(&m.branch) {
            report
                .behind_branches
                .push((m.branch.clone(), "跟进期间这条分支被检出了".to_string()));
        } else {
            match move_branch(repo, &m.branch, &m.new, &m.old) {
                Ok(()) => report.moved_branches.push(m.branch.clone()),
                Err(e) => report.behind_branches.push((m.branch.clone(), e.message)),
            }
        }
        fault::reach(fault::Point::OtherMoved, None);
    }
    // 换成这次落下的快照，不留空窗（2026-11-26 使用报告第 2.4 节）
    let landed = match (&s.new_tip, s.head_read_ms) {
        (Some(tip), Some(at_ms)) => Some(Landed { tip, at_ms }),
        _ => None,
    };
    renew_mark_after_follow(repo, landed);
    // 跟进完成：准备开始之前到的事件都已反映在新基线里（C1h），留在旧基线上的文件除外。之后才到的、
    // 碰到留下的文件的，留给下一次
    if let Some(cutoff) = report.evidence_cutoff_ms {
        let held: Vec<&str> = report.held_back.iter().map(|h| h.path.as_str()).collect();
        prune_inbox(
            repo,
            &|e| e.at_ms <= cutoff && !touches_held(&e.paths, &held),
            unix_now_ms(),
        );
    }
    // 按组提交记录：S 的提交没有任何本地分支还含着，记录就没用了（跟进把它们换掉或改写了）；
    // 有分支没跟进到（冲突、被检出）时留着，下次跟进还要用。另有 14 天上限
    prune_group_records(
        repo,
        &|r| no_branch_contains(repo, &r.commits),
        group_now_ms(),
    );
    trim_pins(repo, &j.opid);
    fault::reach(fault::Point::BeforeFinish, None);
    svn_journal::remove(repo)?;
    Ok(FollowOutcome::Done {
        report: Box::new(report),
    })
}

/// 事件的路径碰到部分跟进留在旧基线上的文件：路径就是它，或者是它所在的目录（提交框里勾的是目录）。
///
/// 这类事件的提交没进新基线（2026-12-09 现场：tau.py 留在 r40258，r40268 的事件却被清掉，下一次跟进
/// 认不出是自己的提交）。整条事件留着：别的路径已经在基线里，下一次跟进不会再带进来，线索用不上，无害。
fn touches_held(paths: &[String], held: &[&str]) -> bool {
    paths.iter().any(|p| {
        held.iter().any(|h| {
            *h == p.as_str()
                || h.strip_prefix(p.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    })
}

/// 钉住旧索引的 ref 只留最近 [`KEEP_PINS`] 个【待决 D3】。失败不让跟进失败：ref 多几个无害。
fn trim_pins(repo: &str, opid: &str) {
    const PINS: &str = "refs/mygitclient/follow/";
    let out = crate::engine::git_read::or_cli(
        "列钉住的索引",
        || crate::engine::git_read::refs_newest_first(repo, PINS),
        || {
            Ok(run_git(
                repo,
                &[
                    "for-each-ref",
                    // 后写的键优先。同一秒的按名字：opid 以纳秒开头，新的排前面
                    "--sort=-refname",
                    "--sort=-committerdate",
                    "--format=%(refname)",
                    PINS,
                ],
            )?
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>())
        },
    );
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            log::warn!("列钉住的索引失败：{}", e.message);
            return;
        }
    };
    let current = format!("{PINS}{opid}");
    for name in out.iter().skip(KEEP_PINS).filter(|n| **n != current) {
        if let Err(e) = run_git(repo, &["update-ref", "-d", name]) {
            log::warn!("删除钉住的索引 {name} 失败：{}", e.message);
        }
    }
}

// —— 崩溃恢复 ——

enum Resumed {
    Finished(FollowOutcome),
    /// 已回到一致状态、journal 已删，重新跟进一次。
    Again,
}

fn resume_locked(repo: &str, j: &mut Journal) -> Result<Resumed> {
    if j.phase != Phase::FollowPublishing {
        return Err(GitError::new(
            "svn_follow_unknown_phase",
            format!(
                "跟进记录停在 {:?}，这个版本不认识。请不要手工去动分支指针，把记录交给开发者。",
                j.phase
            ),
        ));
    }
    match steps(j)?.step {
        // 基线要么动了要么没动，两种都是一致状态。重新跟进时分别走 F1 与分支跟进入口
        FollowStep::Baseline => {
            svn_journal::remove(repo)?;
            Ok(Resumed::Again)
        }
        // 走到这里 CAS 分支还没开始，残留的 index.lock 就算是我们的也只是半成品，rename 进去就毁了
        // 索引，只能删。没记过「锁是我方建的」的不是我们的：活着的 git 等编辑器时 index.lock 在、
        // 句柄已关，删除照样成功（Review 2 探针 P7）。报忙，记录留着，对方结束后再点「继续」
        FollowStep::PrepareIndex => {
            let s = steps(j)?;
            // 自动跟进拼好索引之后、发布基线之前也停在这一步，这时 journal 里已有指纹：拿它核对，
            // 锁要是被换成了别人的（残锁被手工删掉、又有 git 拿了锁），不删（review 低-3）。
            // 没有指纹（手动跟进拼到一半）时照旧：记过「锁是我方建的」就只能是我们的半成品
            let lock = git_dir(repo)?.join("index.lock");
            let ours = match &s.index_blob {
                Some(_) if lock.exists() => lock_is_ours(repo, &lock, s.index_blob.as_deref())?,
                _ => s.lock_created,
            };
            if ours {
                remove_lock(repo)?;
            } else {
                require_index_free(repo)?;
            }
            svn_journal::remove(repo)?;
            Ok(Resumed::Again)
        }
        FollowStep::MoveBranch | FollowStep::SwapIndex => settle_branch_and_index(repo, j),
        FollowStep::MoveOthers => Ok(Resumed::Finished(finish(repo, j)?)),
    }
}

/// 删掉**确认是我方建的** index.lock。别的进程开着它时删不掉（Windows），报错、记录留着。
fn remove_lock(repo: &str) -> Result<()> {
    let lock = git_dir(repo)?.join("index.lock");
    match std::fs::remove_file(&lock) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(GitError::new(
            "svn_index_busy",
            format!(
                "另一个 git 进程正在占用这个仓库的索引（{}：{e}）。记录保留，等它结束后再点「继续」。",
                lock.display()
            ),
        )),
    }
}

/// `.git/index.lock` 是不是我们拼好的那一份。读不了（被占着）也算不是。
fn lock_is_ours(repo: &str, lock: &Path, blob: Option<&str>) -> Result<bool> {
    let (Some(want), Ok(bytes)) = (blob, std::fs::read(lock)) else {
        return Ok(false);
    };
    Ok(blob_of(repo, &bytes)? == want)
}

/// 真实索引的内容就是拼好的那一份：rename 发生过。
///
/// 比 `ls-files --stage` 的指纹，不比字节：一次 `git status` 刷新 stat 就会改写索引，而内容没变
/// （Review 2 第 10 条）。读不出来、对不上（比如 rename 之后外部又 add 过）时按没发生：往回走
/// 总能恢复（见 [`settle_branch_and_index`] 的文档），往前走不一定；报错则会把 journal 卡死。
fn index_was_swapped(repo: &str, want: Option<&str>) -> bool {
    let (Some(want), Ok(now)) = (want, run_git(repo, LS_STAGE)) else {
        return false;
    };
    blob_of(repo, now.as_bytes()).is_ok_and(|have| have == want)
}

/// 把分支移回 OLD。不在 NEW_TIP 上时什么都不做：要么没移过，要么外部移走了，都不归我们管。
fn restore_branch(repo: &str, branch: &str, old_head: &str, new_tip: &str) -> Result<()> {
    if ref_oid(repo, branch)?.as_deref() == Some(new_tip) {
        move_branch(repo, branch, old_head, new_tip)?;
    }
    Ok(())
}

/// 拼好的索引被手工删了，HEAD 又被带到了 NEW_TIP 上（[`head_left`]）：往回走不了，照 OLD →
/// NEW_TIP 重拼一份。手里没有快照与作者了，每条路径都按拿不准处理（保留暂存或三方合并）。
fn recompose_index(repo: &str, j: &mut Journal, old_head: &str, new_tip: &str) -> Result<Resumed> {
    let opid = j.opid.clone();
    let mut prepared = prepare_index(repo, &opid, old_head, new_tip, &|_| PathFacts::default())?;
    record_prepared(repo, j, &prepared, FollowStep::MoveBranch)?;
    prepared.keep_lock_on_drop();
    settle_branch_and_index(repo, j)
}

/// 崩在 index.lock 拼好之后、rename 完成之前（或者刚 rename 完）。
///
/// 往回走（移回分支、重新跟进）总是安全的：就算 rename 其实发生过，索引 == NEW_TIP、分支 ==
/// OLD，重新跟进时这些路径都走「索引正好等于新 HEAD」那一行，结果相同。**例外是 [`head_left`]**：
/// 这时 HEAD 不在我们能移回去的分支上，只能往前。
fn settle_branch_and_index(repo: &str, j: &mut Journal) -> Result<Resumed> {
    let branch = need(&j.orig_branch, "origBranch")?;
    let old_head = need(&j.orig_head, "origHead")?;
    let s = steps(j)?;
    let new_tip = need(&s.new_tip, "newTip")?;
    let step = s.step;
    let lock = git_dir(repo)?.join("index.lock");
    let ours = lock_is_ours(repo, &lock, s.index_blob.as_deref())?;
    let swapped =
        step == FollowStep::SwapIndex && index_was_swapped(repo, s.index_stages.as_deref());
    let left = head_left(repo, &branch, &new_tip);

    if !ours {
        // 我们的锁不在了。走到 SwapIndex 且索引内容已是拼好的那份：rename 发生过（路径上若有锁也
        // 是别人的，不碰）。否则是有人手工删了锁：分支已移、索引是旧的，必须移回去或者重拼
        if swapped {
            advance(repo, j, FollowStep::MoveOthers)?;
            return Ok(Resumed::Finished(finish(repo, j)?));
        }
        if left {
            return recompose_index(repo, j, &old_head, &new_tip);
        }
        restore_branch(repo, &branch, &old_head, &new_tip)?;
        svn_journal::remove(repo)?;
        return Ok(Resumed::Again);
    }

    // 锁是我们的：外部 git 这段时间一直进不来，能往前就往前
    let give_up = |repo: &str, cause: Option<GitError>| -> Result<Resumed> {
        restore_branch(repo, &branch, &old_head, &new_tip)?;
        remove_lock(repo)?;
        svn_journal::remove(repo)?;
        match cause {
            Some(e) => Err(baseline_kept(e)),
            None => Ok(Resumed::Again),
        }
    };
    let at = ref_oid(repo, &branch)?;
    let at_old = at.as_deref() == Some(old_head.as_str());
    let at_new = at.as_deref() == Some(new_tip.as_str());
    if !left && (!head_on(repo, &branch) || !(at_old || at_new)) {
        return give_up(repo, None);
    }
    if !left && at_old {
        steps_mut(j)?.step = FollowStep::MoveBranch;
        svn_journal::write(repo, j)?;
        if move_branch(repo, &branch, &new_tip, &old_head).is_err() {
            return give_up(repo, None);
        }
    }
    fault::reach(fault::Point::BranchMoved, None);
    if !head_at(repo, &new_tip) {
        return give_up(repo, None);
    }
    advance(repo, j, FollowStep::SwapIndex)?;
    fault::reach(fault::Point::BeforeSwap, None);
    if let Err(e) = rename_lock_into_index(&lock) {
        if head_left(repo, &branch, &new_tip) {
            return Err(keep_for_continue(&e));
        }
        return give_up(repo, Some(e));
    }
    fault::reach(fault::Point::IndexSwapped, None);
    advance(repo, j, FollowStep::MoveOthers)?;
    Ok(Resumed::Finished(finish(repo, j)?))
}

/// 测试注入点：在发布的固定位置模拟进程死掉，或者插进一段外部操作。
///
/// # 为什么需要它（Review Focus 4、5）
///
/// 「`checkout -b` 恰好落在两次核对之间」「崩在 CAS 与 rename 之间」都是时序，fixture 造不出来。
/// 做法同 `svn_tombstone::fault`：线程局部，发布全程在调用线程上同步执行，`cargo test` 并行跑的
/// 其他测试碰不到；没有 arm 时每个注入点只是几次线程局部读。生产代码里没有地方 arm 它。
///
/// [`crash_at`] 用 `resume_unwind` 退出：journal 与 `.git/index.lock` 留在磁盘上，同步锁随 unwind
/// 释放，对应操作系统回收崩溃进程的句柄。`held` 让 [`PreparedIndex`] 的 Drop 不删锁：真实崩溃时
/// Drop 不会跑。
///
/// 只给集成测试用，`#[doc(hidden)]`。
#[doc(hidden)]
pub mod fault {
    use crate::engine::svn_follow_index::PreparedIndex;
    use crate::engine::tsvn_hooks::HookHealth;
    use std::cell::{Cell, RefCell};

    /// 发布途中可注入的位置，按执行顺序。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Point {
        /// 准备阶段读完 HEAD，还没扫描工作副本
        HeadRead,
        /// 准备阶段录完新基线，还没读收件箱
        Recorded,
        /// 准备阶段做完，还没拿同步锁
        Prepared,
        /// journal 写好，还没动 `svn/base`
        Journaled,
        /// `svn/base` 已移动
        BaseMoved,
        /// journal 已记 `prepare-index`，还没拿索引锁
        BeforePrepare,
        /// 索引锁已建，journal 已记下锁是我方的，索引还没开始拼
        IndexLocked,
        /// 索引拼好并记进 journal，还没核对 HEAD
        IndexPrepared,
        /// 第一次核对 HEAD 通过，还没 CAS 当前分支
        HeadChecked,
        /// 当前分支已 CAS，还没第二次核对
        BranchMoved,
        /// journal 已记 `swap-index`，还没 rename
        BeforeSwap,
        /// rename 已完成，journal 还没记 `move-others`
        IndexSwapped,
        /// 每处理完一条其他分支
        OtherMoved,
        /// 快照与钉住的 ref 都收拾好了，还没删 journal
        BeforeFinish,
        /// 手动跟进的 S1 做完，还没 rebase
        ManualStashed,
    }

    /// [`crash_at`] 的 panic payload。
    pub struct Crashed;

    /// [`call_at`] 登记的回调。
    type Hook = (Point, Box<dyn FnMut()>);

    thread_local! {
        static CRASH: Cell<Option<Point>> = const { Cell::new(None) };
        static CALL: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static GIT_VERSION: RefCell<Option<String>> = const { RefCell::new(None) };
        static HOOK_HEALTH: RefCell<Option<HookHealth>> = const { RefCell::new(None) };
        static NO_TWO_END: Cell<bool> = const { Cell::new(false) };
    }

    /// 本线程上跟进不做两端判定（档 1），和 0.11.0 及以前一样：测试要造出旧版本留下的现场
    /// （冲突后只发布了基线、分支落后）。
    pub fn without_two_end() -> Armed {
        NO_TWO_END.with(|c| c.set(true));
        Armed(())
    }

    pub(crate) fn two_end_off() -> bool {
        NO_TWO_END.with(Cell::get)
    }

    /// 本线程上跟进读到的钩子健康状态换成 `h`：测试不读写注册表。
    pub fn pretend_hook_health(h: HookHealth) -> Armed {
        HOOK_HEALTH.with(|g| *g.borrow_mut() = Some(h));
        Armed(())
    }

    pub(crate) fn pretended_hook_health() -> Option<HookHealth> {
        HOOK_HEALTH.with(|g| g.borrow().clone())
    }

    /// 守卫一 drop，本线程上全部注入都撤销。
    #[must_use = "守卫一 drop，注入就撤销"]
    pub struct Armed(());

    /// 本线程上走到 `p` 时进程「死掉」。
    pub fn crash_at(p: Point) -> Armed {
        CRASH.with(|c| c.set(Some(p)));
        Armed(())
    }

    /// 本线程上每次走到 `p` 时先跑 `f`。
    pub fn call_at(p: Point, f: impl FnMut() + 'static) -> Armed {
        CALL.with(|c| *c.borrow_mut() = Some((p, Box::new(f))));
        Armed(())
    }

    /// 本线程上预检读到的 `git --version` 换成 `v`。开发机的 git 够新，走不到拒绝那一支。
    pub fn pretend_git_version(v: &str) -> Armed {
        GIT_VERSION.with(|g| *g.borrow_mut() = Some(v.to_string()));
        Armed(())
    }

    impl Drop for Armed {
        fn drop(&mut self) {
            CRASH.with(|c| c.set(None));
            CALL.with(|c| *c.borrow_mut() = None);
            GIT_VERSION.with(|g| *g.borrow_mut() = None);
            HOOK_HEALTH.with(|g| *g.borrow_mut() = None);
            NO_TWO_END.with(|c| c.set(false));
        }
    }

    pub(crate) fn pretended_git_version() -> Option<String> {
        GIT_VERSION.with(|g| g.borrow().clone())
    }

    /// 注入点本身。`held` 是此刻手里的 [`PreparedIndex`]。
    pub(crate) fn reach(p: Point, held: Option<&mut PreparedIndex>) {
        // 取出来再调：回调里可能再走到注入点（git 命令不会，但别让 RefCell 成为前提）
        if let Some((at, mut f)) = CALL.with(|c| c.borrow_mut().take()) {
            if at == p {
                f();
            }
            CALL.with(|c| *c.borrow_mut() = Some((at, f)));
        }
        if CRASH.with(Cell::get) == Some(p) {
            if let Some(h) = held {
                h.keep_lock_on_drop();
            }
            std::panic::resume_unwind(Box::new(Crashed));
        }
    }
}
