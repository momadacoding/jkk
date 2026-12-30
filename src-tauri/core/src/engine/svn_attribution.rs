//! 归属判断：重放一条分支时，哪些 commit 的哪些路径已经在 SVN 上、要取 SVN 的版本。
//!
//! 用户在 TortoiseSVN 里提交，git 这边没有对应的记录，只能推断。每个 commit 的每条路径有三种结论：
//!
//! - **取 SVN 版本**（[`BranchRule::take_svn`]）：commit 在这条路径上的改动不再单独重放；
//! - **拿不准**（[`BranchRule::unsure`]）：有线索说交过，但核对没通过。照常重放，报告里列出来；
//! - 其余照常重放。
//!
//! # 依据与先后
//!
//! | 依据 | 什么时候 | 适用范围 |
//! |---|---|---|
//! | 自己提交过：失焦快照、reflog、按组提交记录，经 [`supersede_plan`] 核对 | 重放之前 | 线索覆盖到的 commit |
//! | 上一次冲突框的结论（`svn_follow_superseded`） | 重放之前，当前分支、HEAD、新基线都没变时 | 按 commit 记，其他分支也含着的同样用 |
//! | 快照进来的 SVN 内容（[`SnapshotRule`]） | 重放之前 | 各分支按自己的基线算 |
//! | 两端判定（`svn_follow_two_end`） | 重放冲突之后，[`BranchRule::learn_from_conflict`] | 各分支按自己的两端算 |
//!
//! 几种依据取并集。任何一种说能换，「拿不准」就不再列它。报告里分来源时，「自己提交过」和两端判定
//! 优先于快照（[`BranchRule::split_by_reason`]）。Local-Only commit 从不取 SVN 版本。
//!
//! 「用磁盘上的内容跟进」不在这里：那要用户看过冲突框再点，由 `svn_follow` 单独处理。
//!
//! 本模块只读，不写磁盘、不动 ref；判断出错只记日志，方向是少换。

use crate::engine::git_cli::run_git_code;
use crate::engine::git_read;
use crate::engine::svn_basemap::read_base_map;
use crate::engine::svn_follow_disk::{
    supersede_safe, touched_paths, SupersedeBlobs, SupersedeCheck, SupersedeEntries,
};
use crate::engine::svn_follow_mark::FollowMark;
use crate::engine::svn_follow_superseded::{self, Superseded};
use crate::engine::svn_follow_two_end::{tier_one, TwoEndBranch};
use crate::engine::svn_group_record::read_records as read_group_records;
use crate::engine::svn_replay::{commits_between, entries_at, ReplayCommit, FOLLOW_CODES};
use crate::engine::svn_snapshot::SnapshotRule;
use crate::engine::svn_sync::ExternalChange;
use crate::engine::svn_sync_check::local_branches;
use crate::engine::svn_util::short;
use crate::engine::tsvn_inbox::{CommitEvidence, HookEvidence};
use crate::error::Result;
use std::collections::{BTreeMap, BTreeSet};

/// (原 commit, 路径) 的列表，报告里 `rewritten` / `snapshot` 的形状。
pub(crate) type PathsByCommit = Vec<(String, Vec<String>)>;

/// 档 1 换掉的路径：原 commit → 路径。
type TwoEnd = BTreeMap<String, BTreeSet<String>>;

/// 判断要用的线索，都由调用方读好。
pub(crate) struct Clues<'a> {
    /// 当前分支与它的 HEAD。
    pub branch: &'a str,
    pub head: &'a str,
    /// 失焦快照。
    pub mark: Option<&'a FollowMark>,
    /// TortoiseSVN 钩子的本机事件；钩子不健康时是 `None`。
    pub events: Option<&'a HookEvidence>,
    /// 快照之后才进基线的路径。`None`：分不清先后，快照这一路不用。
    pub after_mark: Option<&'a BTreeSet<String>>,
    /// 最后一次 SVN 提交的作者是我的路径。没有钩子事件时才用。
    pub mine_by_author: &'a BTreeSet<String>,
    /// 这次跟进带进来的 SVN 改动。
    pub changes: &'a [ExternalChange],
    /// 新基线就是现在的 `svn/base`：上一次冲突框的结论还可能成立。
    pub same_base: bool,
    /// 只进性能记录。
    pub lagging: bool,
    pub incoming: usize,
}

/// 一次跟进的全部归属结论，各分支共用。用 [`Self::branch`] 取某条分支的。
pub(crate) struct Attribution<'a> {
    repo: &'a str,
    new_base: &'a str,
    /// 自己提交过的：原 commit → 核对结果。
    own: BTreeMap<String, SupersedeCheck>,
    /// 按组提交记录：路径 → 用户选中的提交；以及最近一次 SVN 提交就是按组提交的路径
    /// （见 [`group_record_sources`]）。只供 [`BranchRule::unsure`] 决定要不要提醒。
    chosen: BTreeMap<String, BTreeSet<String>>,
    settled: BTreeSet<String>,
    snapshot: SnapshotRule<'a>,
}

impl<'a> Attribution<'a> {
    pub fn gather(repo: &'a str, new_base: &'a str, clues: &Clues) -> Self {
        // F2 ①：早于失焦快照的 commit 里，被我在快照之后用 TortoiseSVN 提交过的路径取 SVN 版本
        // 有钩子事件时，「我在快照之后提交的」直接取本机提交事件，不按作者猜（分析 §6.13.3 表第 3 行）
        let mine: BTreeSet<String> = match clues.events {
            Some(ev) => mine_after_mark(repo, clues.mark, ev),
            None => clues.mine_by_author.clone(),
        };
        let replaceable: BTreeSet<String> = match clues.after_mark {
            Some(after) => mine.intersection(after).cloned().collect(),
            None => BTreeSet::new(),
        };
        let mut sources: Vec<SupersedeSource> = clues
            .mark
            .filter(|_| !replaceable.is_empty())
            .map(|m| SupersedeSource {
                from: "失焦快照".to_string(),
                head: m.head_oid.clone(),
                paths: replaceable.clone(),
            })
            .into_iter()
            .collect();
        // 快照写漏时也认得出（2026-11-30 使用报告方案 A）
        sources.extend(reflog_sources(
            repo,
            clues.events,
            clues.changes,
            clues.head,
        ));
        // 按组提交自己的记录：不看钩子健康，带着「只许换哪些提交」（计划 2026-12-17 Task 3b）
        let (group_sources, only, settled) =
            group_record_sources(repo, clues.changes, new_base, clues.head);
        sources.extend(group_sources);
        // 换之前逐个提交核对，改动不全在 SVN 版本里就不换（2026-11-26 使用报告第 6.2 节）
        let mut plan = supersede_plan(repo, &sources, &only, new_base, clues.branch, clues.head);
        // 上一次冲突框之后又点了一次「跟进」：这期间失焦会盖掉快照，重算可能认不出上次换掉的。分支、HEAD、
        // 新基线都没变，上次核对过的结论照样成立
        if clues.same_base {
            for (oid, paths) in
                svn_follow_superseded::load(repo, clues.branch, clues.head, new_base)
            {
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
            let mark = clues.mark;
            // `r40198@1764311447000+`：revision、提交开始时刻、是否晚于快照（`+` 晚于，`-` 不晚于）
            let hook_commits = clues.events.map(|e| {
                e.commits
                    .iter()
                    .map(|c| {
                        let at = c.t_commit_ms.map_or("?".to_string(), |t| t.to_string());
                        let after = if committed_after_mark(mark, c) {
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
                "lagging": clues.lagging,
                "incoming": clues.incoming,
                "replaceableByMark": replaceable.len(),
                "sources": source_list,
                "commits": commit_list,
            })
        });
        Self {
            repo,
            new_base,
            own: plan,
            chosen: only,
            settled,
            snapshot: SnapshotRule::new(repo, new_base),
        }
    }

    /// 手动跟进用：不重新收集线索，只认冲突框那次存下的结论（为什么不能重算见 `svn_follow_superseded`）。
    pub fn saved(repo: &'a str, branch: &str, head: &str, new_base: &'a str) -> Self {
        let own = svn_follow_superseded::load(repo, branch, head, new_base)
            .into_iter()
            .map(|(oid, safe)| {
                let refused = BTreeSet::new();
                (oid, SupersedeCheck { safe, refused })
            })
            .collect();
        Self {
            repo,
            new_base,
            own,
            chosen: BTreeMap::new(),
            settled: BTreeSet::new(),
            snapshot: SnapshotRule::new(repo, new_base),
        }
    }

    /// 一条分支上的结论。`scope` 是分支自己的基线，`commits` 是 `scope..head`，从旧到新。
    pub fn branch<'r>(
        &'r self,
        name: &'r str,
        scope: &'r str,
        head: &'r str,
        commits: &'r [ReplayCommit],
    ) -> BranchRule<'r> {
        BranchRule {
            all: self,
            name,
            scope,
            head,
            commits,
            learned: BTreeMap::new(),
        }
    }
}

/// 一条分支的归属结论。
pub(crate) struct BranchRule<'r> {
    all: &'r Attribution<'r>,
    name: &'r str,
    pub scope: &'r str,
    pub head: &'r str,
    pub commits: &'r [ReplayCommit],
    /// 两端判定（档 1）认出的：原 commit → 路径。
    learned: TwoEnd,
}

impl BranchRule<'_> {
    pub fn new_base(&self) -> &str {
        self.all.new_base
    }

    /// `c` 上要取 SVN 版本的路径。
    pub fn take_svn(&self, c: &ReplayCommit) -> BTreeSet<String> {
        let mut p = self.own_or_learned(c);
        p.extend(self.all.snapshot.paths(self.scope, c));
        p
    }

    /// 要用户确认的：自己提交过、但核对没通过，照常重放了。重放完成之后问，`dropped` 是重放后丢弃的提交。
    ///
    /// 不列：
    /// - 丢弃的提交：在分支上什么都没留下；
    /// - 被别的依据换掉的路径：报告两节说法会相反；
    /// - 按组提交就是这个文件最近一次 SVN 提交时，用户没选的提交：留下它是用户自己选的，照常重放正是要的
    ///   结果。选中了却留在分支上的照旧列。
    pub fn unsure(&self, dropped: &[String]) -> PathsByCommit {
        self.commits
            .iter()
            .filter(|c| !dropped.contains(&c.oid))
            .filter_map(|c| {
                let check = self.all.own.get(&c.oid)?;
                let by_snapshot = self.all.snapshot.paths(self.scope, c);
                let learned = self.learned.get(&c.oid);
                let left_out = |p: &String| {
                    let chosen = self.all.chosen.get(p);
                    self.all.settled.contains(p) && !chosen.is_some_and(|s| s.contains(&c.oid))
                };
                let kept: Vec<String> = check
                    .refused
                    .difference(&by_snapshot)
                    .filter(|p| !learned.is_some_and(|l| l.contains(*p)) && !left_out(p))
                    .cloned()
                    .collect();
                (!kept.is_empty()).then(|| (c.oid.clone(), kept))
            })
            .collect()
    }

    /// 重放在 `files` 上冲突了：做两端判定，认出的加进 [`Self::take_svn`]。返回有没有新认出的，
    /// 有就值得从头再重放一次。
    pub fn learn_from_conflict(&mut self, files: &[String]) -> bool {
        let mut grew = false;
        for (oid, paths) in self.two_end_paths(files) {
            let e = self.learned.entry(oid).or_default();
            for p in paths {
                grew |= e.insert(p);
            }
        }
        grew
    }

    /// 两端判定改变了的第一个 commit 的下标：它和之后的重放结果都不能再用。
    pub fn first_learned(&self) -> Option<usize> {
        self.commits
            .iter()
            .position(|c| self.learned.contains_key(&c.oid))
    }

    pub fn learned_paths(&self) -> impl Iterator<Item = &String> {
        self.learned.values().flatten()
    }

    pub fn forget_learned(&mut self) {
        self.learned.clear();
    }

    /// 自己提交过的那一份，存给手动跟进（`svn_follow_superseded`）。
    pub fn own_all(&self) -> Superseded {
        self.commits
            .iter()
            .map(|c| (c.oid.clone(), self.own(c)))
            .filter(|(_, p)| !p.is_empty())
            .collect()
    }

    /// 按快照规则换掉、要告诉用户的路径（[`SnapshotRule::reported_paths`]）。
    pub fn snapshot_paths(&self) -> PathsByCommit {
        self.commits
            .iter()
            .filter_map(|c| {
                let p = self.all.snapshot.reported_paths(self.scope, c);
                (!p.is_empty()).then(|| (c.oid.clone(), p.into_iter().collect()))
            })
            .collect()
    }

    /// 把重放换过的路径按来源分开：(6.10 快照内容, F2 ① 我自己提交到 SVN 的)。两条规则都命中的
    /// 算 F2 ①：那是我自己的提交，「你已经提交到了 SVN」比「多半是快照」更准。
    pub fn split_by_reason(&self, rewritten: PathsByCommit) -> (PathsByCommit, PathsByCommit) {
        let mut snap = Vec::new();
        let mut own = Vec::new();
        for (oid, paths) in rewritten {
            let (hits, reported, mine) = match self.commits.iter().find(|c| c.oid == oid) {
                Some(c) => (
                    self.all.snapshot.paths(self.scope, c),
                    self.all.snapshot.reported_paths(self.scope, c),
                    self.own_or_learned(c),
                ),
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

    fn own(&self, c: &ReplayCommit) -> BTreeSet<String> {
        // Local-Only 不是中间版本：换成 SVN 版本等于把本地补丁静默扔掉（Review 2 第 2 条）。
        // 真的被带上服务器时重放会变空或冲突，由 F3 与冲突出口接手
        if c.local_only {
            return BTreeSet::new();
        }
        let check = self.all.own.get(&c.oid);
        check.map(|s| s.safe.clone()).unwrap_or_default()
    }

    fn own_or_learned(&self, c: &ReplayCommit) -> BTreeSet<String> {
        let mut p = self.own(c);
        p.extend(self.learned.get(&c.oid).into_iter().flatten().cloned());
        p
    }

    /// `svn_follow::replay_with_two_end` 的一轮判定。判定出错不连累跟进：记日志，当作一个都没认出。
    fn two_end_paths(&self, files: &[String]) -> TwoEnd {
        let Some(shared_upto) = shared_with_others(self.all.repo, self.name, self.commits) else {
            return BTreeMap::new();
        };
        let b = TwoEndBranch {
            scope: self.scope,
            tip: self.head,
            new_base: self.all.new_base,
            commits: self.commits,
            shared_upto,
            codes: &FOLLOW_CODES,
        };
        match tier_one(self.all.repo, &b, files) {
            Ok(found) => {
                let paths: BTreeSet<&String> = found.values().flatten().collect();
                for p in paths {
                    log::info!(
                        "两端判定：{} 上 {p} 的净改动已经全部在 SVN 上，改过它的提交换成 SVN 版本",
                        self.name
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
}

/// 这次本机 SVN 提交开始的时刻晚于失焦快照。有一个时刻不知道就不算：拿不准。
pub(crate) fn committed_after_mark(mark: Option<&FollowMark>, c: &CommitEvidence) -> bool {
    matches!((mark.and_then(|m| m.at_ms), c.t_commit_ms), (Some(m), Some(t)) if m < t)
}

/// 有钩子事件时，我在快照之后用 TortoiseSVN 提交、而且快照的基线里还没有的路径。
///
/// 只比时刻不够：收尾快照记的是读 HEAD 的时刻（`write_commit_mark`），那之后、扫描工作副本之前就完成的
/// 提交已经在那次跟进的新基线里，那次也核对过、把没交上去的改动留在了分支上。再算一次「快照之后」，同事
/// 改到旁边时冲突块里分不清，留下的改动会被静默换掉（独立 review）。部分跟进留在旧基线上的文件，快照的
/// 基线里记的是旧 revision，照常算。基线读不出来时一条都不算，方向是少换。
fn mine_after_mark(repo: &str, mark: Option<&FollowMark>, ev: &HookEvidence) -> BTreeSet<String> {
    let Some(base) = mark.and_then(|m| m.base_oid.as_deref()) else {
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
        .filter(|c| committed_after_mark(mark, c))
        .flat_map(|c| c.paths.iter().filter(|p| already(p) < c.revision))
        .cloned()
        .collect()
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
    events: Option<&HookEvidence>,
    changes: &[ExternalChange],
    tip: &str,
) -> Vec<SupersedeSource> {
    let Some(ev) = events else {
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
