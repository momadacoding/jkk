//! 跟进报告的数据类型：跟进做了什么，给界面显示，也随 journal 落盘。
//!
//! 单独成模块：`svn_journal` 要存它，跟进的流程又要用 journal，放在 `svn_follow` 里两边就互相依赖。
//! 经 `RestoreOutcome` 仍有一条间接的循环（`svn_restore_local_only` 要读 journal），这里没有消除。
//! 字段名与 `default` 是落盘格式，旧版本写的 journal 要能读回来。

use crate::engine::git_read::LineStat;
use crate::engine::svn_follow_index::ComposeReport;
use crate::engine::svn_leak::Leak;
use crate::engine::svn_restore_local_only::RestoreOutcome;
use crate::engine::svn_sync::ExternalChange;
use std::collections::BTreeMap;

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
    /// SVN 内容（事故分析 6.10，`svn_snapshot::SnapshotRule`）。与 `rewritten` 不重复。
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
    /// 「放回 Local-Only 补丁」写回磁盘（使用报告 9.1，`svn_restore_local_only`）。
    /// 跟进本身不写；点按钮时每条条件现场重验。
    #[serde(default)]
    pub restorable: Vec<String>,
    /// 跟进完成后自动放回的结果（`svn_follow::with_restore`）。`restorable` 为空、或者跟进没走到完成时为
    /// `None`。`restorable` 里没放回的文件都在 `skipped` 里，写着原因，也进了待放回清单。
    #[serde(default)]
    pub restore: Option<RestoreOutcome>,
    /// 分支上保留下来的 commit 改过、SVN 侧也有新内容的文件（分析 §6.12 条件 11），逐个标出重放
    /// 结果与磁盘是否逐字节相同。核对出错时为空（自动跟进因此不做，见 `svn_follow::auto_blocker`）。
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
    /// 用户不知情（或认不出知情）的泄漏。非空时自动跟进不做（`svn_follow::auto_blocker` 条件 8）。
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
