//! 写前 operation journal（spec §7.6）。`sync_in`、`sync_out` 与跟进（计划 Task 10）共用。
//!
//! # 「写前」是字面意思
//!
//! 任何一步修改落地**之前**，journal 必须已经在磁盘上。spec §7.3.1 记了反例：
//! 原来的步骤顺序把 `git stash push` 排在写 journal 之前，崩在那条缝里，用户的
//! WIP 就变成一个匿名 stash 条目躺在 reflog 里，客户端重开后对它一无所知。
//!
//! # 所有权由锁界定
//!
//! 拿到 `svn_lock` 才允许读写本文件（§5.1.1）。没有这条，两个进程会互相覆盖
//! journal，被覆盖那一方的 stash OID 全部丢失。本模块**不自己去拿锁**——
//! 那会让「谁持有锁」这件事散到两处；调用方（`sync_in` / `sync_out`）负责。
//!
//! 例外是**只读**的 [`read`]：UI 要在没拿锁的情况下显示「上次同步未完成」
//! （spec §5.1「读操作不阻塞」）。读到的可能是另一个进程正在推进的状态，
//! 所以它的结论只能用来显示，不能用来决定动作。

use crate::engine::svn_follow_report::FollowReport;
use crate::error::{GitError, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

const JOURNAL_FILE: &str = "mygitclient-sync.json";

/// 哪条流程留下的 journal。恢复入口据此分流（§7.6：`publishing-baseline` 是两个
/// 流程共用的阶段名，但父提交与返回入口完全不同，不能套用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    #[default]
    SyncIn,
    SyncOut,
    Follow,
    /// 手动跟进（计划 Task 13）。阶段与 `sync_in` 共用 Start…ApplyingStash，继续 / 放弃也走
    /// `sync_in` 的入口；单独一个 flow 是因为它不切基线、不跑 `svn update`，恢复时不能套用 S3–S7。
    FollowManual,
    /// 按组提交（`svn_group_commit`）。不切分支、不动索引，只在 F 上写文件、`svn commit` F；
    /// 恢复走 `svn_group_commit::resume_group_commit`，不能套用别的流程的任何一步。
    GroupCommit,
}

/// 流程停在哪一步。字符串**逐字**取自 spec §7.6 的两张表，不要「优化」拼写：
/// 它是落在用户磁盘上的线序格式，改一个字符就读不回上一版写的 journal。
/// `tests/svn_journal.rs::every_phase_uses_the_exact_string_from_the_spec` 钉着。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    // —— sync_in ——
    #[default]
    Start,
    Stashing,
    Stashed,
    Rebase,
    /// S10：正在 / 已经把 stash 取回来（计划 A2，spec §7.6 本期补上）。
    ///
    /// 没有它的话，S9 成功之后只剩 `rebase`，崩溃重开时分不清 stash 有没有
    /// apply 过——再 apply 一次会撞上自己留下的改动。配合 [`Journal::stash_applied`]。
    ApplyingStash,
    // —— 两个流程共用的录制阶段 ——
    CapturingBaseline,
    PublishingBaseline,
    BaselineReady,
    // —— sync_out ——
    Prepare,
    BuildingDeliver,
    DeliverBuilt,
    CheckedOut,
    SvnStaged,
    Committing,
    PostCommit,
    RestoringBranch,
    // —— 跟进（计划 Task 10）——
    /// 发布阶段，走到哪一步看 [`FollowSteps::step`]。
    FollowPublishing,
    // —— 按组提交（`svn_group_commit`）——
    /// G1–G2：登记新增文件、把 F 写成 T。到这一步为止服务器确定没变。
    GroupWriting,
    /// G3：`svn commit` 即将发出或已经发出，结果要查证。
    GroupCommitting,
    /// G4：提交的结局已知（`committed_rev`）或已记下拿不准（`group.commit_unknown`），正在写回。
    GroupRestoring,
}

/// 跟进发布走到了哪一步：**这一步即将执行，或者已经执行**（写前日志，见模块头）。
///
/// 恢复靠它分清残留的 `.git/index.lock` 是什么：停在 [`Self::PrepareIndex`] 时只可能是半成品，
/// 只能删；[`Self::MoveBranch`] 及之后才是拼好的索引（日志 Task 8 遗留第 2 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FollowStep {
    /// CAS 移动 `svn/base`。「分支跟进」入口没有这一步。
    #[default]
    Baseline,
    /// 持 IndexLock 拼新索引。
    PrepareIndex,
    /// 核对 HEAD，CAS 移动当前分支。
    MoveBranch,
    /// 再核对 HEAD，把 index.lock rename 成 index。
    SwapIndex,
    /// CAS 移动其他分支，然后收尾。
    MoveOthers,
}

/// 一条要移动的分支。CAS 的旧值与新值都在这里，重开时不用重放。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchMove {
    pub branch: String,
    pub old: String,
    pub new: String,
}

/// 跟进的发布进度。旧 / 新基线记在 `baselineOidBefore` / `newBaselineOid`，当前分支记在
/// `origBranch` / `origHead`，这里只放跟进才有的东西。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowSteps {
    pub step: FollowStep,
    /// 当前分支要移到哪里。`None`：当前分支重放冲突，这次只发布基线。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_tip: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<BranchMove>,
    /// 拼好的索引的 blob OID。恢复时拿它认 `.git/index.lock` 是不是我们那一份：重开时那个路径上
    /// 可能已经是别的 git 进程的锁，rename 过去等于把别人的半成品当索引。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_blob: Option<String>,
    /// 拼好的索引 `ls-files --stage` 的指纹。锁没了之后靠它判断 rename 发生过没有：stat 刷新
    /// 会改写索引的字节，不改这份内容。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_stages: Option<String>,
    /// `.git/index.lock` 是我方建的（`prepare_index` 建锁后立刻写）。停在
    /// [`FollowStep::PrepareIndex`] 时只有这条记录能证明路径上的锁可以删。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock_created: bool,
    /// `new_tip` 里的本地工作都早于这一刻（unix 毫秒）：准备时读到 HEAD 的时刻。收尾快照用它
    /// （`svn_follow_mark::write_commit_mark`）。`None`：用了磁盘内容，或者旧版本留下的记录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_read_ms: Option<i64>,
    /// 重开之后要交给用户的报告。泄漏告警只在这次跟进里看得见，不能因为崩溃就丢了。
    pub report: FollowReport,
}

/// D4 前后一个 svn 节点的登记状态（spec §8.5；计划 B5 / B6）。
///
/// `status` 是 `<wc-status item>` 原样（`unversioned` / `added` / `deleted` /
/// `missing` / `modified` …）。`dir` 是**记录当下**磁盘上它是不是目录：
/// `svn status --xml` 不给 `kind`（计划开工前实测 M2-E1），而撤销时文件可能已经
/// 不在了，到那时再查磁盘就晚了。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SvnNode {
    pub path: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dir: bool,
}

/// [`Journal::last_error`]：错误码、给用户看的原话、发生时刻（Unix 秒）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastError {
    pub code: String,
    pub message: String,
    pub at: u64,
}

/// [`Journal::kept_server`] 的一项：路径与服务器内容的 blob，`blob` 为 `None` 表示服务器删掉了它。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

/// journal 的全部字段（spec §7.6 的 JSON 样例）。
///
/// `sync_out` 的大部分字段现在就定义：本模块拥有这个文件格式，等 Phase 3 再加
/// 会让两期写出的 journal 互相读不了。**空值一律 `skip_serializing_if`**，
/// 让 `sync_in` 写出来的文件保持干净可读。
///
/// # ⚠️ `default` 只加在可选字段上，**绝不加在容器上**
///
/// 2026-09-25 独立 review 抓到：容器级 `#[serde(default)]` 会让**缺字段**的
/// JSON 静默读成默认值。实测 `{"opid":"x","flow":"sync_out","startedAt":7}`
/// 读回来是 `phase: Start`——而界面对 `start` 说的是「还没有动过工作目录里的
/// 任何东西，可以直接当作没发生过」。对一次实际停在 `svn-staged`（`.svn` 里
/// 挂着 add / delete 登记）的流程说这句话，是界面能说出的最有害的一句。
///
/// 下面四个「脊梁」字段没有 `skip_serializing_if`，所以我们写出去的 journal
/// 一定带着它们；读的时候缺任何一个都应当是**硬错误**，走
/// `svn_journal_corrupt` 那条路，与模块开头那条「三种结果必须分开」一致。
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    // —— 脊梁四件：缺一即 corrupt，不得有 default ——
    pub opid: String,
    pub flow: Flow,
    pub phase: Phase,
    pub started_at: u64,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_head: Option<String>,
    /// push **之前**的 `refs/stash`。负责区分「push 没落地」和「push 落地了但
    /// reflog 被外部 `stash clear` 抹掉了」——后者要报错停下，不能当成没事
    /// 发生（§7.3.1）。`None` 表示当时还没有 stash。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash_ref_before: Option<String>,
    /// **不可变 OID**，绝不是 `stash@{N}`（§7.6.1：那是栈位置，不是身份。
    /// 任何一次新的 stash 都会把 `stash@{0}` 挤走，按位置恢复会应用到别人的 WIP）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash_oid: Option<String>,
    /// S10 的 `git stash apply` 已经执行过（成功或留下冲突）。
    ///
    /// 为真时「继续」只做 drop，**不再 apply**。在 apply 返回之后、drop 之前落盘；
    /// 崩在这两步之间时它仍是 false，继续会再 apply 一次——2026-09-25 实测 git
    /// 此时拒绝（「would be overwritten」）且不动任何文件，所以最坏是一条报错。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stash_applied: bool,
    /// S3 的 checkout 即将执行（或已执行）：HEAD 可能已经离开过原分支。
    ///
    /// 没有可压的改动时 phase 一路停在 `stashed` 走过 S3–S5，单看 phase 分不出
    /// 「HEAD 从没离开」与「去过基线又回来了」，而只有后者会留下 checkout 残留
    /// （PR #49 review #2）。在 checkout **之前**落盘：崩在两步之间时它为真而 HEAD 没动，
    /// 最坏是多做一次残留比对。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left_orig: bool,
    /// 往回走（回退 / 放弃）时进入的 `applying-stash`：分支已回到更新前的位置。
    ///
    /// `applying-stash` 两个方向共用，继续 / 放弃的结局与横幅文案却完全不同——往回走时
    /// 基线（至少对这条分支）没有推进，报 `Done` 或「分支已在新基线上」都是假话
    /// （PR #49 review #3）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rolling_back: bool,
    /// 手动跟进的 S10 没能带 `--index` 放回（W7）：内容都在，「已暂存」的状态没保住。
    /// 和 [`Self::stash_applied`] 一起落盘：崩在放回之后时，收尾仍要把这件事告诉用户。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stage_lost: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_rev_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_oid_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_baseline_oid: Option<String>,
    /// 手动跟进的 S9 要逐个 pick 的 commit（事故分析 6.10）。空 = 照原样 `rebase <新基线>`。
    ///
    /// 非空时按分支上的顺序：命中快照内容的 commit 换成 C'（那些路径已换回父提交的版本），其余是原
    /// commit，整个都是快照内容的不出现；一个都不剩时是 `["noop"]`（`svn_follow::snapshot_todo`）。
    /// 在写 journal 之前算好、一起落盘：崩在 rebase 开始之前时，继续要用同一份列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rebase_todo: Vec<String>,

    /// 更新的「放弃」已经动手、回原分支后要写回服务器内容的 W-file（2026-11-28 修订计划 A5）。
    ///
    /// 内容存成原样字节的 blob（`hash-object -w --no-filters`），不放内存：大的美术文件一次读进来
    /// 会撑爆内存，崩溃也会丢。非空 = 这次放弃还没走完：「继续」被拒，再点「放弃」接着写回。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_server: Vec<KeptFile>,

    /// 上一次「更新 / 继续 / 放弃」失败、记录留着时的原因（2026-11-30 事故）。重开 jkk 时恢复框据此说
    /// 「上次卡在哪、下一步做什么」，不用再让用户回忆。旧版本写的记录没有它，读进来是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<LastError>,

    // —— 以下只有 sync_out 用（§7.6 末尾三段）——
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub svn_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub svn_deleted: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_parent_dirs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_only_commits: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_start_rev: Option<u64>,
    /// D1 清单里的 M（spec §8.6.2：查证要「本次提交的完整路径集合」）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub svn_modified: Vec<String>,
    /// D4 第一条 svn 命令**之前**的白名单 svn 状态（spec §8.5）。撤销的不变量是
    /// 「回到这份快照」，计划 B6：撤销时以「当前 − 它」重算差量，不只信 `svn_delta`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub svn_status_before: Vec<SvnNode>,
    /// D4 之后相对 `svn_status_before` 新增的登记（spec §8.5 的 `svnDelta`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub svn_delta: Vec<SvnNode>,
    /// `deliver_ref` 指向的 OID。D8a 的父提交（spec §8.2.2），D4.9 的断言对象。
    /// 单独记一份：ref 被删之后（崩在 D10 收尾中途）仍要知道它是谁。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_oid: Option<String>,
    /// D5 的 `Committed revision N`。读不出来时为空，D7 会从 `nodeRevs` 重新得到。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_rev: Option<u64>,

    // —— 以下只有跟进用 ——
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_steps: Option<FollowSteps>,

    // —— 以下只有按组提交用（`orig_branch` / `orig_head` / `baseline_oid_before` /
    // `commit_message` / `svn_status_before` / `new_parent_dirs` / `committed_rev` 与交付共用）——
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupJournal>,
}

/// F 里的一个文件在按组提交里的全部状态。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupJournalFile {
    pub path: String,
    /// `A` 或 `M`。
    pub status: String,
    /// 提交前磁盘应当是的内容（分支 HEAD 里的 blob）。
    pub head_blob: String,
    /// 提交的内容（基线 + S 里的 blob）。磁盘 == 它才写回。
    pub target_blob: String,
    /// 写 T 之前磁盘上的**原始字节**（`hash-object -w --no-filters`）。写回用它，不用 HEAD blob
    /// 过一遍过滤器：一个字节都不变，换行、编码都和提交前一样。
    pub raw_blob: String,
}

/// [`Journal::group`]。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupJournal {
    /// S：这一组的提交（分支上的顺序）。写进按组提交记录，跟进只换它们。
    pub commits: Vec<String>,
    pub files: Vec<GroupJournalFile>,
    /// 查「这次提交发生了没有」用的路径与它提交前的 revision：`svn log -r HEAD:<rev>` 里找带着
    /// 本次 opid 的 revision。有修改的文件时是第一个；只有新增文件时是它最近的受控祖先目录。
    pub log_path: String,
    pub log_rev: u64,
    /// `svn commit` 退出非零、又不能确定服务器没变（`classify_commit_failure` 的 Unknown）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commit_unknown: bool,
}

/// `<repo_root>/.git/mygitclient-sync.json`。与 `svn_lock::lock_path` 同一约定。
pub fn journal_path(repo_root: &str) -> PathBuf {
    Path::new(repo_root).join(".git").join(JOURNAL_FILE)
}

/// 原子写入：临时文件 → `sync_all` → rename（§7.6：「半个 JSON 比没有 JSON 更糟」）。
///
/// 临时文件名带 pid + 纳秒，理由同 `svn_attributes::write_attributes`：固定名字
/// 在并发下会互相截断对方写到一半的内容。
pub fn write(repo_root: &str, j: &Journal) -> Result<()> {
    let target = journal_path(repo_root);
    let dir = target.parent().expect("journal 路径一定有父目录");
    std::fs::create_dir_all(dir)?;
    sweep_stale_tmp(dir);

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!("{JOURNAL_FILE}.{}.{nanos}.tmp", std::process::id()));

    // `GitError` 没有 `From<serde_json::Error>`，必须 `map_err`
    // （与 `svn_config::write_config` 同一写法）。
    let body = serde_json::to_vec_pretty(j)
        .map_err(|e| GitError::new("svn_journal_encode", format!("journal 序列化失败: {e}")))?;
    // 从创建 tmp 起到 rename 为止，任何一步失败都要把 tmp 删掉（2b 第二轮
    // review R7：原来只有 rename 失败那条路径会清）。收进一个闭包，是为了让
    // 「所有 `?` 都在清理范围里」由结构保证，而不是靠每个调用点记得。
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&body)?;
        // rename 是原子的，但「新内容已经落盘」不是它保证的。
        // 少了这一步，断电后可能 rename 生效了而内容还是空的。
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        GitError::new("io", format!("替换 journal 失败: {e}"))
    })?;
    // 每一步都经过这里，记一行就有了整条时间线（2026-11-30 事故只能从 perf 记录里倒推阶段）
    log::info!(
        target: "sync_journal",
        "{repo_root}：{:?} / {:?}（opid {}，leftOrig {}，rollingBack {}，stash {:?}）",
        j.flow,
        j.phase,
        j.opid,
        j.left_orig,
        j.rolling_back,
        j.stash_oid
    );
    Ok(())
}

/// 读 journal。
///
/// **三种结果必须分开**：没有（上次干净收尾）、有且能解析、有但坏了。
/// 第三种绝不能退化成第一种——那等于把用户 stash 的 OID 悄悄丢掉，而恢复代码
/// 会以为「上次什么都没做」，磁盘上工作区却已经被清空了。
pub fn read(repo_root: &str) -> Result<Option<Journal>> {
    let p = journal_path(repo_root);
    let bytes = match std::fs::read(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|e| {
        GitError::new(
            "svn_journal_corrupt",
            format!(
                "上次同步留下的记录（{}）读不出来：{e}。\
                 文件已原样保留——它是判断上次停在哪里的唯一现场，请勿删除，\
                 先把它交给开发者。",
                p.display()
            ),
        )
    })
}

/// 删除 journal。不存在也算成功——收尾路径会无条件调它。
pub fn remove(repo_root: &str) -> Result<()> {
    match std::fs::remove_file(journal_path(repo_root)) {
        Ok(()) => {
            log::info!(target: "sync_journal", "{repo_root}：记录已删除");
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// 删掉前人留下的 `mygitclient-sync.json.*.tmp`（2b 第二轮 review R7）。
///
/// 只有持锁者写 journal（模块头「所有权由锁界定」），所以写入这一刻目录里的
/// 其它 tmp 必然是崩溃留下的残骸。删不掉就算了：它只占几百字节，不影响正确性。
fn sweep_stale_tmp(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("{JOURNAL_FILE}.");
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) && name.ends_with(".tmp") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 别的流程（更新、交付、跟进）碰到按组提交留下的 journal 时给的错误。它们的「继续 / 放弃」
/// 一步都不能套用：按组提交没切过分支、没 stash，只在 F 上写过文件。
pub(crate) fn group_commit_unsupported() -> GitError {
    GitError::new(
        "svn_group_commit_unfinished",
        "这条记录是「按组提交」留下的，按组提交没有收尾。请用顶部横幅上的「恢复」处理，\
         不要手工去动文件或分支。",
    )
}

/// 别的流程在入口处发现 journal 时报的错：按组提交留下的换成 [`group_commit_unsupported`]，其余照旧用
/// 调用方给的 `otherwise`。那些流程原来的文案说「继续」或「放弃」，按组提交的横幅上只有「恢复」。
pub(crate) fn unfinished_for(j: &Journal, otherwise: GitError) -> GitError {
    if j.flow == Flow::GroupCommit {
        group_commit_unsupported()
    } else {
        otherwise
    }
}
