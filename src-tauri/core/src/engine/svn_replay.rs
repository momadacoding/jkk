//! 对象层重放引擎：交付（D0.5 摘 Local-Only）与跟进（分析 §6.5 F2、§6.11.3）共用。
//!
//! # 为什么在对象层重放
//!
//! `git merge-tree --write-tree --merge-base=<C^> <cur> <C>` 与 cherry-pick 用同一套合并
//! 引擎（ort），但只产出对象：磁盘、索引、HEAD、worktree 注册一样都不碰（W10 / W11）。
//! 交付的预览、跟进的准备阶段都不拿锁，所以重放不能留下任何需要事后清理的东西——
//! 没有任何 ref 指着重放结果，直到调用方自己去 CAS。
//!
//! # 跟进比交付多出来的两个开关
//!
//! - **丢弃变空（`drop_empty`）：** 结果树与**当前父提交**（上一个重放结果）的树相同就丢弃
//!   （W18：与 onto 的树比，两个方向都会错）。原本就空的 commit 保留，与 git rebase 默认一致。
//! - **自己提交的路径取 SVN 版本（`superseded`）：** 对 C 给出路径集合 P，把 C 的树里 P 的
//!   条目换成 C^ 的条目得到 C'，再重放 C'（W19）。merge-tree 对 P 看到的是「theirs 没改」，
//!   直接取 onto 的版本，W10-R2 不再冲突，W14 不再出现重复内容。
//!
//! 另有「已全部提交」捷径 [`all_committed`]（W20），先于逐个重放判断，不要求线性。
//!
//! 代价：`--merge-base` 要 git ≥ 2.40，旧 git 报调用方给的 `too_old` 码。

use crate::engine::git_cli::{
    merge_tree_stdin_usable, run_git, run_git_code, run_git_env, run_git_stdin_env,
    supported_git_version, GitLineSession,
};
use crate::engine::graph::parse_local_only;
use crate::engine::perf;
use crate::engine::svn_baseline::{TempFile, TempIndex};
use crate::engine::svn_util::short;
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};

/// 调用方各自的错误码。交付与跟进的错误要落在各自的前端引导上，引擎不替它们选。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayCodes {
    /// 冲突本身不是错误（[`ReplayOutcome::Conflict`]），这个码给调用方把它变成错误时用。
    pub conflict: &'static str,
    /// git 不认识 `--merge-base`（退出 129）。
    pub too_old: &'static str,
    /// `too_old` 的文案：升级之外还有什么出路，只有调用方说得清。
    pub too_old_message: &'static str,
    /// 其余意外失败（读不懂输出、merge-tree 异常退出、P 里放了目录等内部错误）。
    pub failed: &'static str,
}

/// 重放给跟进的错误码。`too_old` 是兜底：预检已经挡在 F1 之前。
pub(crate) const FOLLOW_CODES: ReplayCodes = ReplayCodes {
    conflict: "svn_follow_conflict",
    too_old: "svn_follow_git_too_old",
    too_old_message: "跟进需要 git ≥ 2.43，请升级 git。",
    failed: "svn_follow_replay_failed",
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayCommit {
    pub oid: String,
    pub parents: Vec<String>,
    pub subject: String,
    /// 完整 message（`%B`）。
    pub body: String,
    /// `Local-Only: true`，判定与图上的角标同一份实现（`graph::parse_local_only`）。
    pub local_only: bool,
}

pub struct ReplayOpts<'a> {
    pub drop_empty: bool,
    /// 对每个 commit 给出「已被自己更晚的 SVN 提交取代」的路径集合 P。**只能放文件路径**
    /// （W19：喂目录会写坏索引），遇到目录报 `codes.failed`。
    pub superseded: &'a dyn Fn(&ReplayCommit) -> BTreeSet<String>,
    /// 对每个 commit 给出「冲突时直接采用的结果」（路径 → blob，设计
    /// `2026-11-25-follow-resolve-with-disk.md`）。merge 冲突、且冲突路径**全部**在里面时，在冲突树上
    /// 把这些条目换掉，当作干净的结果继续；有一个不在里面就照旧冲突。不冲突的路径不用它。
    ///
    /// 用过它的 commit 以及之后的 commit 都不进 `memo`：其他分支共用 memo，命中就会悄悄带上
    /// 只属于当前分支的结果（设计 §11 第 2 条）。
    pub resolved: &'a dyn Fn(&ReplayCommit) -> BTreeMap<String, Resolution>,
    pub codes: ReplayCodes,
}

/// 冲突文件在 merge-tree 输出里的一个条目。`stage` 1 是合并基础（C^，换过路径时是 C' 的父提交），
/// 2 是我们这边（onto 加上已重放的提交），3 是被重放的 commit；缺哪个就是哪边没有这个文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictStage {
    pub stage: u8,
    pub mode: String,
    pub oid: String,
}

/// [`ReplayOpts::resolved`] 的一项：冲突文件直接采用的 blob 与 mode。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub mode: String,
    pub blob: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayOutcome {
    Done {
        tip: String,
        /// 原 OID → 新 OID；丢弃的 commit 映射到它父提交的新 OID。
        map: BTreeMap<String, String>,
        dropped: Vec<String>,
        /// (原 OID, 换成 SVN 版本的路径)。只列真正换了条目的路径（C 没改的路径换不换都一样）。
        rewritten: Vec<(String, Vec<String>)>,
        /// (原 OID, 冲突时采用了 [`ReplayOpts::resolved`] 的路径)。
        resolved: Vec<(String, Vec<String>)>,
    },
    /// 在原 commit `at` 处冲突。什么都没有发布——重放只建了对象。
    Conflict {
        at: String,
        /// 没有解决的冲突文件（[`ReplayOpts::resolved`] 给了结果的不在内）。
        files: Vec<String>,
        /// merge-tree 写出的冲突树：冲突文件里带着冲突标记。只是对象，没有 ref 指着；
        /// 给冲突框取预览用（事故分析 6.5）。
        tree: String,
        /// `files` 里每个文件的 stage 条目，按 stage 升序。
        stages: BTreeMap<String, Vec<ConflictStage>>,
    },
}

/// 交付用：不换任何路径。
pub fn no_superseded(_: &ReplayCommit) -> BTreeSet<String> {
    BTreeSet::new()
}

/// 不给任何冲突指定结果：冲突就是冲突。
pub fn no_resolved(_: &ReplayCommit) -> BTreeMap<String, Resolution> {
    BTreeMap::new()
}

/// `base..head`，从旧到新（`--topo-order --reverse`；区间里有 merge 也照列）。
pub fn commits_between(
    repo: &str,
    base: &str,
    head: &str,
    codes: &ReplayCodes,
) -> Result<Vec<ReplayCommit>> {
    for oid in [base, head] {
        require_oid(oid, codes.failed)?;
    }
    crate::engine::git_read::or_cli(
        "列分支上的提交",
        || {
            Ok(crate::engine::git_read::linear_commits(repo, base, head)?
                .into_iter()
                .map(|c| ReplayCommit {
                    local_only: parse_local_only(&c.body),
                    oid: c.oid,
                    parents: c.parents,
                    subject: c.subject,
                    body: c.body,
                })
                .collect())
        },
        || commits_between_by_cli(repo, base, head, codes),
    )
}

fn commits_between_by_cli(
    repo: &str,
    base: &str,
    head: &str,
    codes: &ReplayCodes,
) -> Result<Vec<ReplayCommit>> {
    let out = run_git(
        repo,
        &[
            "log",
            "--reverse",
            "--topo-order",
            "--format=%H%x00%P%x00%s%x00%B%x1e",
            &format!("{base}..{head}"),
        ],
    )?;
    let mut list = Vec::new();
    for rec in out.split('\u{1e}') {
        let rec = rec.trim_start_matches('\n');
        if rec.is_empty() {
            continue;
        }
        let mut f = rec.splitn(4, '\0');
        let (Some(oid), Some(parents), Some(subject), Some(body)) =
            (f.next(), f.next(), f.next(), f.next())
        else {
            return Err(GitError::new(
                codes.failed,
                format!("读不懂 git log 的输出：{rec:?}"),
            ));
        };
        list.push(ReplayCommit {
            oid: oid.to_string(),
            parents: parents.split_whitespace().map(str::to_string).collect(),
            subject: subject.to_string(),
            body: body.to_string(),
            local_only: parse_local_only(body),
        });
    }
    Ok(list)
}

/// 一次重放里每个提交的结果，连同得出它的全部输入，供同一条分支再重放时沿用（跟进有几轮冲突时，每解决
/// 一轮就要再重放一遍；点「用磁盘上的内容跟进」时又是一遍）。
///
/// 与 `memo` 的区别：memo 只按原 commit 查，跨分支共享，所以用过 [`ReplayOpts::resolved`] 的结果不能进去。
/// 这里只给当前分支用，那些结果也记，并且**每次都核对输入**——新的父提交、换掉的路径、冲突处指定的
/// blob、`drop_empty` 全部相同才算数，有一项不同就照常重放。因此基线变了、分支变了、磁盘上的冲突文件又
/// 改过，都不需要另外作废。
///
/// git 配置（提交者身份、merge driver）与 merge 属性也影响结果，但这里不看：跨命令留着用的调用方自己核对
/// （`svn_follow::reuse_stamp`）。
#[derive(Debug, Default)]
pub struct ReplayReuse {
    kept: BTreeMap<String, Kept>,
}

#[derive(Debug)]
struct Kept {
    parent: String,
    swapped: Vec<String>,
    /// 冲突时采用的指定结果；空的是没有冲突（没冲突时根本不看 [`ReplayOpts::resolved`]）。
    given: BTreeMap<String, Resolution>,
    drop_empty: bool,
    /// 等于 `parent` 是丢弃。
    result: String,
}

impl ReplayReuse {
    /// 只留 `commits` 里的，免得跨多次跟进越攒越多。
    pub fn keep_only(&mut self, commits: &[ReplayCommit]) {
        let oids: BTreeSet<&str> = commits.iter().map(|c| c.oid.as_str()).collect();
        self.kept.retain(|oid, _| oids.contains(oid.as_str()));
    }

    /// `c` 在同样的输入下的结果。对象要真的还在、而且接在 `cur` 上：它没有 ref 指着，可能已经被 gc。
    fn find(
        &self,
        repo: &str,
        c: &ReplayCommit,
        cur: &str,
        swaps: &[Swap],
        opts: &ReplayOpts,
    ) -> Option<&Kept> {
        let k = self.kept.get(&c.oid).filter(|_| !fault::reuse_off())?;
        let same = k.parent == cur
            && k.drop_empty == opts.drop_empty
            && k.swapped.iter().eq(swaps.iter().map(|s| &s.path))
            && (k.given.is_empty() || {
                let now = (opts.resolved)(c);
                k.given.iter().all(|(p, r)| now.get(p) == Some(r))
            });
        let there = || {
            k.result == cur
                || matches!(rev_parse(repo, &format!("{}^", k.result)), Ok(p) if p == cur)
        };
        (same && there()).then_some(k)
    }
}

/// 把 `commits`（从旧到新、线性）逐个重放到 `onto` 上。**不写任何 ref、不动磁盘与索引。**
///
/// `memo` 跨多次调用共享（R20）：几条分支共享的 commit 只重放一次。否则 `commit_like`
/// 每次取当前时间作提交者时间，会得到 OID 不同的重复 commit。命中时核对它确实接在当前链上
/// ——调用方对不同的 onto 共用一份 memo 是编程错误，报 `codes.failed`，不猜。
///
/// 冲突返回 [`ReplayOutcome::Conflict`]；只有 git 太旧或意外失败才是 `Err`。
pub fn replay_onto(
    repo: &str,
    onto: &str,
    commits: &[ReplayCommit],
    opts: &ReplayOpts,
    memo: &mut BTreeMap<String, String>,
) -> Result<ReplayOutcome> {
    replay_onto_reusing(repo, onto, commits, opts, memo, &mut ReplayReuse::default())
}

/// 同 [`replay_onto`]，另外沿用、并补记 `reuse` 里的结果。冲突时已经走过的那一段也记下了：给出冲突的结果
/// 再调一次，就从冲突的那个提交接着往后。
pub fn replay_onto_reusing(
    repo: &str,
    onto: &str,
    commits: &[ReplayCommit],
    opts: &ReplayOpts,
    memo: &mut BTreeMap<String, String>,
    reuse: &mut ReplayReuse,
) -> Result<ReplayOutcome> {
    let codes = &opts.codes;
    let mut cur = onto.to_string();
    // 当前父提交的树，懒取：只有 drop_empty 才用得上
    let mut cur_tree: Option<String> = None;
    let mut map = BTreeMap::new();
    let mut dropped = Vec::new();
    let mut rewritten = Vec::new();
    let mut resolved_paths = Vec::new();
    // 用过指定结果之后，这条链上的重放结果只属于这一次调用：不查也不写 memo（[`ReplayOpts::resolved`]）
    let mut private = false;
    // 整次重放共用一个 merge-tree 进程，按需才起；离开本函数（含 `?` 早退）时随 drop 收掉
    let mut ms = MergeSession::new();

    for c in commits {
        let parent = single_parent(c, codes)?;
        let p = (opts.superseded)(c);
        let swaps = if p.is_empty() {
            Vec::new()
        } else {
            swaps_for(repo, c, parent, &p, codes)?
        };
        if !swaps.is_empty() {
            rewritten.push((
                c.oid.clone(),
                swaps.iter().map(|s| s.path.clone()).collect(),
            ));
        }

        if let Some(prev) = memo.get(&c.oid).filter(|_| !private).cloned() {
            // 新 commit 不可能等于它自己的父提交，所以 prev == cur ⇔ 上次是丢弃
            if prev == cur {
                dropped.push(c.oid.clone());
            } else {
                let pp = rev_parse(repo, &format!("{prev}^"))?;
                if pp != cur {
                    return Err(GitError::new(
                        codes.failed,
                        format!(
                            "内部错误：{} 的重放结果 {} 不接在当前的重放链上（{}）。",
                            short(&c.oid),
                            short(&prev),
                            short(&cur)
                        ),
                    ));
                }
                cur = prev.clone();
                cur_tree = None;
            }
            map.insert(c.oid.clone(), prev);
            continue;
        }

        if let Some(k) = reuse.find(repo, c, &cur, &swaps, opts) {
            if !k.given.is_empty() {
                private = true;
                resolved_paths.push((c.oid.clone(), k.given.keys().cloned().collect()));
            }
            if k.result == cur {
                dropped.push(c.oid.clone());
            } else {
                cur = k.result.clone();
                cur_tree = None;
            }
            map.insert(c.oid.clone(), cur.clone());
            if !private {
                memo.insert(c.oid.clone(), cur.clone());
            }
            continue;
        }
        let mut kept = Kept {
            parent: cur.clone(),
            swapped: swaps.iter().map(|s| s.path.clone()).collect(),
            given: BTreeMap::new(),
            drop_empty: opts.drop_empty,
            result: cur.clone(),
        };

        let theirs = if swaps.is_empty() {
            c.oid.clone()
        } else {
            c_prime(repo, c, parent, &swaps, codes)?
        };
        let tree = match ms.merge(repo, &cur, parent, &theirs, c, codes)? {
            Merged::Clean(t) => t,
            Merged::Conflict {
                files,
                tree,
                mut stages,
            } => {
                let given = (opts.resolved)(c);
                let open: Vec<String> = files
                    .iter()
                    .filter(|f| !given.contains_key(*f))
                    .cloned()
                    .collect();
                // 没有一条 stage 行的冲突（目录被拆到两处之类，独立 review 高危 1）没有可替换的文件，
                // 照旧是冲突：空的 `open` 不等于「都解决了」
                if files.is_empty() || !open.is_empty() {
                    stages.retain(|p, _| open.contains(p));
                    return Ok(ReplayOutcome::Conflict {
                        at: c.oid.clone(),
                        files: open,
                        tree,
                        stages,
                    });
                }
                let edits: Vec<(String, Option<(String, String)>)> = files
                    .iter()
                    .map(|f| {
                        let r = &given[f];
                        (f.clone(), Some((r.mode.clone(), r.blob.clone())))
                    })
                    .collect();
                private = true;
                kept.given = files
                    .iter()
                    .map(|f| (f.clone(), given[f].clone()))
                    .collect();
                resolved_paths.push((c.oid.clone(), files));
                edit_tree(repo, &tree, &edits, codes)?
            }
        };
        if opts.drop_empty {
            let ct = match cur_tree.take() {
                Some(t) => t,
                None => rev_parse(repo, &format!("{cur}^{{tree}}"))?,
            };
            let became_empty = tree == ct && !originally_empty(repo, &c.oid, parent)?;
            cur_tree = Some(ct);
            if became_empty {
                dropped.push(c.oid.clone());
                map.insert(c.oid.clone(), cur.clone());
                if !private {
                    memo.insert(c.oid.clone(), cur.clone());
                }
                reuse.kept.insert(c.oid.clone(), kept);
                continue;
            }
        }
        cur = commit_like(repo, &tree, &cur, &c.oid)?;
        cur_tree = Some(tree);
        map.insert(c.oid.clone(), cur.clone());
        if !private {
            memo.insert(c.oid.clone(), cur.clone());
        }
        kept.result = cur.clone();
        reuse.kept.insert(c.oid.clone(), kept);
    }
    Ok(ReplayOutcome::Done {
        tip: cur,
        map,
        dropped,
        rewritten,
        resolved: resolved_paths,
    })
}

/// 「已全部提交」捷径（W20）：`old_base..head` 改过的每个路径（含删除、mode），`head` 里的
/// 条目都与 `new` 相同，且区间里没有 Local-Only commit。成立时调用方取 NEW_TIP = NEW，
/// 不重放，也不要求线性（区间里可以有 merge commit，U5）。
///
/// 两次 `diff-tree` 的交集为空 ⇔ 上面的条件（与逐路径 `ls-tree` 比较结论一致，W20）。
/// 不带 pathspec，路径都在 stdout 里，没有命令行长度问题。
pub fn all_committed(repo: &str, old_base: &str, head: &str, new: &str) -> Result<bool> {
    for oid in [old_base, head, new] {
        require_oid(oid, "svn_replay_failed")?;
    }
    let mine = changed_paths(repo, old_base, head)?;
    if !mine.is_empty() {
        let vs_new = changed_paths(repo, head, new)?;
        if mine.intersection(&vs_new).next().is_some() {
            return Ok(false);
        }
    }
    // Local-Only 被 TortoiseSVN 一起提交上去时内容也会对上（泄漏），那正是不能静默收掉的情形
    let bodies = crate::engine::git_read::or_cli(
        "读区间里的提交说明",
        || crate::engine::git_read::bodies(repo, old_base, head),
        || {
            let log = run_git(
                repo,
                &["log", "--format=%B%x1e", &format!("{old_base}..{head}")],
            )?;
            Ok(log.split('\u{1e}').map(str::to_string).collect())
        },
    )?;
    Ok(!bodies.iter().any(|b| parse_local_only(b)))
}

pub(crate) fn changed_paths(repo: &str, a: &str, b: &str) -> Result<BTreeSet<String>> {
    crate::engine::git_read::or_cli(
        "比两棵树改了哪些路径",
        || {
            Ok(crate::engine::git_read::tree_changes(repo, a, b)?
                .into_iter()
                .map(|c| c.path)
                .collect())
        },
        || changed_paths_by_cli(repo, a, b),
    )
}

fn changed_paths_by_cli(repo: &str, a: &str, b: &str) -> Result<BTreeSet<String>> {
    let out = run_git(
        repo,
        &[
            "--literal-pathspecs",
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            a,
            b,
        ],
    )?;
    Ok(out
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect())
}

/// C' 里要换掉的一条：把 `path` 写成 C^ 的条目；`entry == None` 表示 C^ 没有它（写 mode 0 删掉）。
struct Swap {
    path: String,
    entry: Option<(String, String)>,
}

/// P 里 C 真正改过的路径及其 C^ 的条目。C 没改的路径在 C 里本来就等于 C^，不用换。
fn swaps_for(
    repo: &str,
    c: &ReplayCommit,
    parent: &str,
    p: &BTreeSet<String>,
    codes: &ReplayCodes,
) -> Result<Vec<Swap>> {
    for path in p {
        if path.is_empty() || path.ends_with('/') || path.contains('\\') {
            return Err(not_a_file(c, path, codes));
        }
    }
    let in_c = ls_entries(repo, &c.oid, p, c, codes)?;
    let in_parent = ls_entries(repo, parent, p, c, codes)?;
    Ok(p.iter()
        .filter(|path| in_c.get(*path) != in_parent.get(*path))
        .map(|path| Swap {
            path: path.clone(),
            entry: in_parent.get(path).cloned(),
        })
        .collect())
}

/// `rev` 的树里 `paths` 各自的 (mode, oid)；不存在的不出现在结果里。目录报内部错误。
///
/// 目录只在 ls-tree 列出它自己的条目时才拦得住：同时问到它下面的路径时，ls-tree 钻进去、不列目录
/// 本身（git 2.51 实测），这里照旧（`git_read::tree_entries` 与 CLI 一致）。
fn ls_entries(
    repo: &str,
    rev: &str,
    paths: &BTreeSet<String>,
    c: &ReplayCommit,
    codes: &ReplayCodes,
) -> Result<BTreeMap<String, (String, String)>> {
    let found = entries_at(repo, rev, paths, codes)?;
    if let Some(dir) = found
        .iter()
        .find_map(|(p, (mode, _))| (mode == "040000").then_some(p))
    {
        return Err(not_a_file(c, dir, codes));
    }
    Ok(found)
}

/// `rev` 的树里 `paths` 各自的 (mode, oid)，不存在的不出现。先在进程内读，读不了（路径写法 ls-tree
/// 另有解释、replace ref 之类）交回 ls-tree。目录不拒绝，mode 给 `040000`。
pub fn entries_at(
    repo: &str,
    rev: &str,
    paths: &BTreeSet<String>,
    codes: &ReplayCodes,
) -> Result<BTreeMap<String, (String, String)>> {
    let list: Vec<String> = paths.iter().cloned().collect();
    crate::engine::git_read::or_cli(
        "列出提交里几条路径的条目",
        || crate::engine::git_read::tree_entries(repo, rev, &list),
        || ls_entries_by_cli(repo, rev, paths, codes),
    )
}

/// [`ls_entries`] 原来的 git 命令。目录照样放进结果（mode `040000`），由调用方拒绝。
fn ls_entries_by_cli(
    repo: &str,
    rev: &str,
    paths: &BTreeSet<String>,
    codes: &ReplayCodes,
) -> Result<BTreeMap<String, (String, String)>> {
    let mut found = BTreeMap::new();
    let list: Vec<&str> = paths.iter().map(String::as_str).collect();
    // 分批：Windows 命令行上限约 32K 字符
    let mut start = 0;
    while start < list.len() {
        let mut end = start;
        let mut len = 0;
        while end < list.len() && (end == start || len + list[end].len() < 16_000) {
            len += list[end].len() + 1;
            end += 1;
        }
        // `--full-tree`：不受 cwd 影响；`--literal-pathspecs`：`[`、`*` 不当 glob（W19 / W20）。
        // 不带 `-r`：路径是目录时列出的是它自己的 tree 条目，正好拿来拒绝
        let mut args = vec![
            "--literal-pathspecs",
            "ls-tree",
            "--full-tree",
            "-z",
            rev,
            "--",
        ];
        args.extend_from_slice(&list[start..end]);
        let out = run_git(repo, &args)?;
        for rec in out.split('\0').filter(|r| !r.is_empty()) {
            let Some((meta, path)) = rec.split_once('\t') else {
                return Err(GitError::new(
                    codes.failed,
                    format!("读不懂 git ls-tree 的输出：{rec:?}"),
                ));
            };
            if !paths.contains(path) {
                continue;
            }
            let mut m = meta.split(' ');
            let (Some(mode), Some(kind), Some(oid)) = (m.next(), m.next(), m.next()) else {
                return Err(GitError::new(
                    codes.failed,
                    format!("读不懂 git ls-tree 的输出：{rec:?}"),
                ));
            };
            // ls-tree 给树打的 mode 就是 040000；按 kind 判，免得 mode 写法有出入时漏拦
            let mode = if kind == "tree" { "040000" } else { mode };
            found.insert(path.to_string(), (mode.to_string(), oid.to_string()));
        }
        start = end;
    }
    Ok(found)
}

/// 给手动跟进的 rebase 用的 C'（事故分析 6.10）：C 里 `paths` 的条目换回 C^ 的，挂在原来的 C^ 上，
/// 作者与 message 取自 C。rebase pick 它时以 C^ 为合并基础，得到的就是「C 的改动减去这些路径」，
/// 与对象层重放里 merge-tree 看到的 theirs 完全一样。`paths` 里 C 没改过的不算；一条都没换时原样
/// 返回 C。
pub fn commit_without(
    repo: &str,
    c: &ReplayCommit,
    paths: &BTreeSet<String>,
    codes: &ReplayCodes,
) -> Result<String> {
    let parent = single_parent(c, codes)?;
    if paths.is_empty() {
        return Ok(c.oid.clone());
    }
    let swaps = swaps_for(repo, c, parent, paths, codes)?;
    if swaps.is_empty() {
        return Ok(c.oid.clone());
    }
    let tree = c_prime_tree(repo, c, &swaps, codes)?;
    commit_like(repo, &tree, parent, &c.oid)
}

/// 构造 C'：临时索引读入 C，把 swaps 写成 C^ 的条目，`write-tree` 后挂在 C^ 上（W19）。
/// C' 只给 merge-tree 当 theirs，元数据无所谓；最终 commit 的元数据仍取自原 C。
fn c_prime(
    repo: &str,
    c: &ReplayCommit,
    parent: &str,
    swaps: &[Swap],
    codes: &ReplayCodes,
) -> Result<String> {
    let tree = c_prime_tree(repo, c, swaps, codes)?;
    let oid = run_git(
        repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            parent,
            "-m",
            "mygitclient: replay C'",
        ],
    )?
    .trim()
    .to_string();
    Ok(oid)
}

/// C 的树把 swaps 写成 C^ 的条目之后的树。
fn c_prime_tree(
    repo: &str,
    c: &ReplayCommit,
    swaps: &[Swap],
    codes: &ReplayCodes,
) -> Result<String> {
    let edits: Vec<(String, Option<(String, String)>)> = swaps
        .iter()
        .map(|s| (s.path.clone(), s.entry.clone()))
        .collect();
    edit_tree(repo, &c.oid, &edits, codes)
}

/// `treeish` 的树把 `edits` 里的条目换掉（`None` 是删掉）之后的树：临时索引读入、
/// `update-index --index-info`、`write-tree`。只放文件路径（W19）。
fn edit_tree(
    repo: &str,
    treeish: &str,
    edits: &[(String, Option<(String, String)>)],
    codes: &ReplayCodes,
) -> Result<String> {
    let idx = TempIndex::empty(repo)?;
    let abs = idx
        .abs_path()
        .map_err(|e| GitError::new(codes.failed, e.message))?;
    let env = [("GIT_INDEX_FILE", abs.as_str())];
    run_git_env(repo, &["read-tree", treeish], &env)?;
    // 两个调用方给的都是完整 OID（commit 或 tree），长度跟着对象格式走
    let zero = "0".repeat(treeish.len());
    let mut input = Vec::new();
    for (path, entry) in edits {
        let line = match entry {
            Some((mode, oid)) => format!("{mode} {oid}\t{path}"),
            None => format!("0 {zero}\t{path}"),
        };
        input.extend_from_slice(line.as_bytes());
        input.push(0);
    }
    run_git_stdin_env(repo, &["update-index", "-z", "--index-info"], &input, &env)?;
    let tree = run_git_env(repo, &["write-tree"], &env)?.trim().to_string();
    // `idx` 在这里离开作用域被删；上面任何一步 `?` 早退也一样
    drop(idx);
    Ok(tree)
}

enum Merged {
    Clean(String),
    Conflict {
        files: Vec<String>,
        tree: String,
        stages: BTreeMap<String, Vec<ConflictStage>>,
    },
}

fn merge(
    repo: &str,
    cur: &str,
    parent: &str,
    theirs: &str,
    c: &ReplayCommit,
    codes: &ReplayCodes,
) -> Result<Merged> {
    let mb = format!("--merge-base={parent}");
    // `-z`：不带它 git 按 core.quotePath（默认 true）把非 ASCII 路径转义成八进制，
    // 冲突文件名就对不上 diff-tree -z 的原样路径（里程碑 review）
    let (code, out) = run_git_code(
        repo,
        &["merge-tree", "--write-tree", "-z", &mb, cur, theirs],
    )?;
    match code {
        0 => Ok(Merged::Clean(
            out.split('\0').next().unwrap_or("").trim().to_string(),
        )),
        1 => Ok(conflict_from(&out)),
        // 129 = 用法错误：多半是 git 太旧，不认识 --merge-base
        129 => Err(GitError::new(codes.too_old, codes.too_old_message)),
        _ => Err(GitError::new(
            codes.failed,
            format!(
                "重放 {} 时 git merge-tree 退出 {code}：{}",
                short(&c.oid),
                out.trim()
            ),
        )),
    }
}

/// 冲突时 merge-tree 的完整输出（从树开始）。第一个字段同样是树：冲突文件以带冲突标记的内容写在里面。
/// 单次调用与会话共用，两边交给下游的东西因此出自同一段解析。
fn conflict_from(out: &str) -> Merged {
    Merged::Conflict {
        files: conflict_files(out),
        tree: out.split('\0').next().unwrap_or("").trim().to_string(),
        stages: conflict_stages(out),
    }
}

/// merge-tree 的 `--stdin` 模式（2.40 就有，但 2.49 起才每条记录 flush，见
/// [`crate::engine::git_cli::MERGE_TREE_STDIN_FLUSHES`]）：每行 `<C^> -- <cur> <theirs>`，每条记录是
/// `<status>\0` 加上单次调用的完整输出再加一个 `\0`。status 1 是干净、0 是冲突，**与退出码相反**；
/// 有冲突时进程照样退出 0（计划 2026-11-30 §1.2，git 2.51 / 2.55 实测与单次调用逐字节相同）。
const MERGE_STDIN: &[&str] = &["merge-tree", "--write-tree", "-z", "--stdin"];

/// 一次 [`replay_onto`] 的合并：先走一个共用的 `merge-tree --stdin` 进程，省掉每个提交起一个进程的
/// 开销；会话出任何问题（起不来、读写出错、读不懂记录、git 太旧不认识 `--stdin`），这个提交就改走
/// 单次调用 [`merge`]，本次重放余下的提交也一样——报错、错误码都与改动前相同（计划 §1.3）。
struct MergeSession {
    inner: Option<GitLineSession>,
    /// 出过一次问题：余下的提交都走单次调用，不再起会话
    broken: bool,
    /// 当前会话答完的行数，只给 [`fault::break_session_after`] 用
    lines: usize,
}

impl MergeSession {
    fn new() -> Self {
        Self {
            inner: None,
            broken: false,
            lines: 0,
        }
    }

    fn merge(
        &mut self,
        repo: &str,
        cur: &str,
        parent: &str,
        theirs: &str,
        c: &ReplayCommit,
        codes: &ReplayCodes,
    ) -> Result<Merged> {
        // 会话那条 proc 记录跨整段重放、包住其间的 commit-tree；每个提交的合并耗时看这一条
        perf::inproc("replay merge", || {
            // 一行里只能有完整的 OID：不是的话（理论上不会）宁可走单次调用，也不把别的东西喂进会话
            let oids_ok = [cur, parent, theirs]
                .iter()
                .all(|o| require_oid(o, codes.failed).is_ok());
            // 低于 MERGE_TREE_STDIN_FLUSHES 的 git 不 flush，起了会话就会在第一次读上永远等下去：
            // 根本不起。这是预期内的老 git，不是会话出错，不打 warn
            let version = fault::pretended_git_version().or_else(supported_git_version);
            let flushes = merge_tree_stdin_usable(version);
            if self.broken || !oids_ok || !flushes || fault::single_forced() {
                return merge(repo, cur, parent, theirs, c, codes);
            }
            match self.via_session(repo, cur, parent, theirs) {
                Ok(m) => Ok(m),
                Err(why) => {
                    // drop 收掉会话：关 stdin、读空、wait
                    self.inner = None;
                    self.broken = true;
                    log::warn!(
                        "重放 {} 时合并会话出错：{why}；本次重放余下的提交改走单次 merge-tree",
                        short(&c.oid)
                    );
                    merge(repo, cur, parent, theirs, c, codes)
                }
            }
        })
    }

    /// `Err` 是会话本身出了问题（说明原因），由调用方退回单次调用。
    fn via_session(
        &mut self,
        repo: &str,
        cur: &str,
        parent: &str,
        theirs: &str,
    ) -> std::result::Result<Merged, String> {
        if self.inner.is_none() {
            let mut s = GitLineSession::spawn(repo, MERGE_STDIN)
                .map_err(|e| format!("起不来：{}", e.message))?;
            self.lines = 0;
            if fault::breaks_after(0) {
                s.kill_for_test();
            }
            self.inner = Some(s);
        }
        let Some(s) = self.inner.as_mut() else {
            return Err("会话不在".to_string());
        };
        s.write_line(&format!("{parent} -- {cur} {theirs}"))
            .map_err(|e| format!("写不进去：{}", e.message))?;
        let status = next_field(s)?;
        let tree = next_field(s)?;
        let tree = String::from_utf8_lossy(&tree).to_string();
        if require_oid(&tree, "").is_err() {
            return Err(format!("树字段不是完整 OID：{tree:?}"));
        }
        match status.as_slice() {
            b"1" => {
                let rest = next_field(s)?;
                if !rest.is_empty() {
                    return Err(format!(
                        "干净合并的树之后应是空字段：{:?}",
                        String::from_utf8_lossy(&rest)
                    ));
                }
                self.lines += 1;
                fault::count_session_line();
                if fault::breaks_after(self.lines) {
                    s.kill_for_test();
                }
                Ok(Merged::Clean(tree))
            }
            b"0" => {
                // 冲突通常就结束重放，说明文字不逐段解析：关 stdin 读到 EOF，剩下的就是这条记录。
                // 「用磁盘内容继续」时下一个提交按需再起一个会话
                let Some(s) = self.inner.take() else {
                    return Err("会话不在".to_string());
                };
                let end = s.finish().map_err(|e| format!("收尾出错：{}", e.message))?;
                if end.code != 0 {
                    return Err(format!("冲突后退出 {}：{}", end.code, end.stderr.trim()));
                }
                let mut body = tree.into_bytes();
                body.push(0);
                body.extend_from_slice(&end.rest);
                // 记录比单次调用的输出多一个结尾 NUL
                if body.pop() != Some(0) {
                    return Err("冲突记录没有以 NUL 结尾".to_string());
                }
                fault::count_session_line();
                Ok(conflict_from(&String::from_utf8_lossy(&body)))
            }
            other => Err(format!(
                "读不懂 status：{:?}",
                String::from_utf8_lossy(other)
            )),
        }
    }
}

/// 会话里的下一个字段；EOF（git 已经退出）也算会话出错。
fn next_field(s: &mut GitLineSession) -> std::result::Result<Vec<u8>, String> {
    match s.read_field() {
        Ok(Some(f)) => Ok(f),
        Ok(None) => Err("git 提前结束了输出".to_string()),
        Err(e) => Err(format!("读不出来：{}", e.message)),
    }
}

/// 测试注入：本线程上让合并全走单次调用，或让会话中途断掉（计划 Task 2）。仿 `svn_follow::fault`。
///
/// 只给集成测试用，`#[doc(hidden)]`。
#[doc(hidden)]
pub mod fault {
    use crate::engine::git_cli::GitVersion;
    use std::cell::Cell;

    thread_local! {
        static SINGLE: Cell<bool> = const { Cell::new(false) };
        static NO_REUSE: Cell<bool> = const { Cell::new(false) };
        static BREAK_AFTER: Cell<Option<usize>> = const { Cell::new(None) };
        static GIT_VERSION: Cell<Option<GitVersion>> = const { Cell::new(None) };
        static SESSION_LINES: Cell<usize> = const { Cell::new(0) };
    }

    /// 本线程上合并会话判断版本时看到的 git 换成 `v`：开发机的 git 够新，走不到「不起会话」那一支。
    pub fn pretend_git_version(v: GitVersion) -> Armed {
        GIT_VERSION.with(|c| c.set(Some(v)));
        Armed(())
    }

    /// 本线程上会话至今答过的行数（只增不减）。对照测试拿它确认真的走了会话，而不是一直静默退回。
    pub fn session_lines() -> usize {
        SESSION_LINES.with(Cell::get)
    }

    pub(super) fn pretended_git_version() -> Option<GitVersion> {
        GIT_VERSION.with(Cell::get)
    }

    pub(super) fn count_session_line() {
        SESSION_LINES.with(|c| c.set(c.get() + 1));
    }

    /// 守卫一 drop，本线程上全部注入都撤销。
    #[must_use = "守卫一 drop，注入就撤销"]
    pub struct Armed(());

    /// 本线程上全部合并走单次调用：对照测试拿它当「改动前」的行为。
    pub fn force_single() -> Armed {
        SINGLE.with(|c| c.set(true));
        Armed(())
    }

    /// 本线程上不沿用任何重放结果（[`super::ReplayReuse`]）：对照测试拿它当「从头重放」。
    pub fn no_reuse() -> Armed {
        NO_REUSE.with(|c| c.set(true));
        Armed(())
    }

    /// 本线程上每个会话答完第 `n` 行之后被杀掉；`n == 0` 是进程一起来就杀掉（等同 git 不认识 `--stdin`）。
    pub fn break_session_after(n: usize) -> Armed {
        BREAK_AFTER.with(|c| c.set(Some(n)));
        Armed(())
    }

    impl Drop for Armed {
        fn drop(&mut self) {
            SINGLE.with(|c| c.set(false));
            NO_REUSE.with(|c| c.set(false));
            BREAK_AFTER.with(|c| c.set(None));
            GIT_VERSION.with(|c| c.set(None));
        }
    }

    pub(super) fn reuse_off() -> bool {
        NO_REUSE.with(Cell::get)
    }

    pub(super) fn single_forced() -> bool {
        SINGLE.with(Cell::get)
    }

    pub(super) fn breaks_after(lines: usize) -> bool {
        BREAK_AFTER.with(|c| c.get() == Some(lines))
    }
}

/// `-z` 形态：`<tree>\0`，随后每条 `<mode> <oid> <stage>\t<path>\0`，一个空字段之后是说明
/// 文字。只认 stage 行，不解析说明文字（W17）。
fn conflict_files(out: &str) -> Vec<String> {
    let mut files: Vec<String> = out
        .split('\0')
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once('\t').map(|(_, p)| p.to_string()))
        .collect();
    files.sort();
    files.dedup();
    files
}

/// 同 [`conflict_files`] 的 stage 行，按路径收拢成条目。读不懂的行跳过：它只给「能不能用磁盘
/// 内容」做判断，缺条目时那边按「不是文本内容冲突」处理，方向是安全的。
fn conflict_stages(out: &str) -> BTreeMap<String, Vec<ConflictStage>> {
    let mut map: BTreeMap<String, Vec<ConflictStage>> = BTreeMap::new();
    for line in out.split('\0').skip(1).take_while(|l| !l.is_empty()) {
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let mut m = meta.split(' ');
        let (Some(mode), Some(oid), Some(stage)) = (m.next(), m.next(), m.next()) else {
            continue;
        };
        let Ok(stage) = stage.parse::<u8>() else {
            continue;
        };
        map.entry(path.to_string())
            .or_default()
            .push(ConflictStage {
                stage,
                mode: mode.to_string(),
                oid: oid.to_string(),
            });
    }
    for v in map.values_mut() {
        v.sort_by_key(|s| s.stage);
    }
    map
}

/// C 里 `paths` 的条目换回 C^ 的之后的树（[`commit_without`] 的树，不建 commit）。`paths` 里 C 没改过的
/// 不算；一条都没换时就是 C 的树。Local-Only 拆分用（`svn_local_only_edit`）。
pub(crate) fn tree_without(
    repo: &str,
    c: &ReplayCommit,
    paths: &BTreeSet<String>,
    codes: &ReplayCodes,
) -> Result<String> {
    let parent = single_parent(c, codes)?;
    let swaps = swaps_for(repo, c, parent, paths, codes)?;
    if swaps.is_empty() {
        return Ok(trees_of(repo, &[c.oid.as_str()])?.remove(0));
    }
    c_prime_tree(repo, c, &swaps, codes)
}

/// `git rev-parse <oid>^{tree} …`，逐个。
fn trees_of(repo: &str, oids: &[&str]) -> Result<Vec<String>> {
    crate::engine::git_read::or_cli(
        "取提交的树",
        || crate::engine::git_read::trees_of(repo, oids),
        || {
            let specs: Vec<String> = oids.iter().map(|o| format!("{o}^{{tree}}")).collect();
            let mut args = vec!["rev-parse"];
            args.extend(specs.iter().map(String::as_str));
            let out = run_git(repo, &args)?;
            let trees: Vec<String> = out.lines().map(|l| l.trim().to_string()).collect();
            if trees.len() != oids.len() {
                return Err(GitError::new(
                    "git_cli",
                    format!(
                        "git rev-parse 给了 {} 行，要 {} 行",
                        trees.len(),
                        oids.len()
                    ),
                ));
            }
            Ok(trees)
        },
    )
}

/// 用 `like` 的作者与 message 在 `parent` 上创建 `tree` 的 commit（计划 B15）。
fn commit_like(repo: &str, tree: &str, parent: &str, like: &str) -> Result<String> {
    let m = crate::engine::git_read::or_cli(
        "读提交的作者与说明",
        || crate::engine::git_read::commit_meta(repo, like),
        || {
            let meta = run_git(
                repo,
                &[
                    "log",
                    "-1",
                    "--date=raw",
                    "--format=%an%x00%ae%x00%ad%x00%B",
                    like,
                ],
            )?;
            let mut f = meta.splitn(4, '\0');
            Ok(crate::engine::git_read::CommitMeta {
                name: f.next().unwrap_or("").to_string(),
                email: f.next().unwrap_or("").to_string(),
                date: f.next().unwrap_or("").to_string(),
                message: f.next().unwrap_or("").trim_end_matches('\n').to_string(),
            })
        },
    )?;
    write_commit(repo, tree, parent, &m.name, &m.email, &m.date, &m.message)
}

/// 用给定的作者与 message 在 `parent` 上创建 `tree` 的 commit；提交者取当前环境（同 `git rebase`）。
/// `date` 是 `--date=raw` 的形态。Local-Only 改写一次读出整条链的元数据之后逐个调它，省掉每个
/// commit 一次 `git log -1`（`svn_local_only_edit`，独立 review 第 5 条）。
pub(crate) fn write_commit(
    repo: &str,
    tree: &str,
    parent: &str,
    name: &str,
    email: &str,
    date: &str,
    msg: &str,
) -> Result<String> {
    let msg = msg.trim_end_matches('\n');
    // message 走 `-F <文件>`（W27）：`-m` 受 Windows 命令行约 32K 字符的上限；`-F -`（stdin）
    // 在 run_git* 下读到的是 null，会产出空 message。内容按 `-m` 的规矩补一个结尾换行
    // （commit-tree 对 `-m` 做 complete_line、对 `-F` 不做），与改造前逐字节相同
    let body = if msg.is_empty() {
        String::new()
    } else {
        format!("{msg}\n")
    };
    let file = TempFile::in_git_dir(repo, "msg", body.as_bytes())?;
    let path = file.abs_path()?;
    let oid = run_git_env(
        repo,
        &["commit-tree", tree, "-p", parent, "-F", &path],
        &[
            ("GIT_AUTHOR_NAME", name),
            ("GIT_AUTHOR_EMAIL", email),
            ("GIT_AUTHOR_DATE", date),
        ],
    )?
    .trim()
    .to_string();
    drop(file);
    Ok(oid)
}

/// 原本就空（C 的树 == C^ 的树）的 commit 不算「变空」，保留。
fn originally_empty(repo: &str, oid: &str, parent: &str) -> Result<bool> {
    let t = trees_of(repo, &[oid, parent])?;
    Ok(t[0] == t[1])
}

fn single_parent<'c>(c: &'c ReplayCommit, codes: &ReplayCodes) -> Result<&'c str> {
    match c.parents.as_slice() {
        [p] => Ok(p.as_str()),
        [] => Err(GitError::new(codes.failed, format!("{} 没有父提交", c.oid))),
        _ => Err(GitError::new(
            codes.failed,
            format!(
                "内部错误：{} {} 是 merge commit，逐个重放不处理 merge（应先过线性检查）。",
                short(&c.oid),
                c.subject
            ),
        )),
    }
}

fn not_a_file(c: &ReplayCommit, path: &str, codes: &ReplayCodes) -> GitError {
    GitError::new(
        codes.failed,
        format!(
            "内部错误：重放 {} 时要换成 SVN 版本的路径 `{path}` 不是文件。只能按文件换，\
             喂目录会写坏临时索引（W19）。",
            short(&c.oid)
        ),
    )
}

fn rev_parse(repo: &str, rev: &str) -> Result<String> {
    crate::engine::git_read::resolve(repo, rev)?.ok_or_else(|| {
        GitError::new(
            "git_cli",
            format!("fatal: Needed a single revision（{rev}）"),
        )
    })
}

/// 空 OID 会让区间退化成 `..head`（= `HEAD..head`），查的就不是那一段了。
fn require_oid(oid: &str, code: &str) -> Result<()> {
    if oid.len() != 40 || !oid.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(GitError::new(
            code,
            format!("重放拿到的不是一个完整 OID：`{oid}`"),
        ));
    }
    Ok(())
}
