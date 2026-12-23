//! Local-Only 泄漏按 hunk 判定（分析 §6.5 F3、§6.11.2；日志 W21）。
//!
//! # 问题
//!
//! 用 TortoiseSVN 直接提交时，Local-Only commit 里的本地补丁（例如注释掉的 log）可能被
//! 一起带上服务器。同一个文件里往往既有 Local-Only 的 hunk、也有正常要提交的功能 hunk
//! （U6），所以按路径交集判断必然误报；判据必须按 hunk。
//!
//! # 为什么不用三方合并或 `git apply`（W21 实测）
//!
//! - 把整个 L 三方重放到 NEW 上：L 改第 5 行、NEW 改第 6 行这种相邻改动会合成一个冲突块，
//!   判不出来。
//! - `git apply --unidiff-zero --check`：零上下文时 git 会按偏移在全文里找匹配，第 5 行与
//!   第 30 行内容相同时互相顶替，给出假阳性。
//!
//! # 做法（M4）
//!
//! 对 Local-Only commit L（父提交 B）改过、又在本次外部变更里的路径 f：
//!
//! 1. 用 `git2::Patch`（context_lines = 0）求 B→NEW 的 hunk，作为 B 行号到 NEW 行号的映射。
//! 2. 对 L 的每个 hunk（B→L，同样零上下文）：
//!    - 与 NEW 的任何 hunk 都不重叠：NEW 没碰这几行，不可能泄漏（不输出）；
//!    - 重叠，且有一个起点更早、改变了行数的 NEW hunk：映射位置拿不准 → [`LeakVerdict::Unknown`]；
//!    - 映射位置上 NEW 的内容逐字等于 L 的 `+` 行 → [`LeakVerdict::Present`]；
//!    - 其余在重叠的 NEW hunk 的新内容里逐行查 L 的 `+` 行：全部查到 → [`LeakVerdict::Present`]，
//!      查到一部分 → [`LeakVerdict::Unknown`]，一条都没有才算没泄漏。
//!
//! 只比映射位置不够（Review 2）：`git commit` 时功能改动和本地补丁落在同一个 hunk 里，L 的行
//! 在 NEW 里往往不在映射位置上（同一点先插了功能行、一个 hunk 只上去一半）。
//!
//! # 还要和基线比（S）
//!
//! B 是 L 的父提交，不是服务器上的内容。Local-Only 提交后面跟着它的 Local-Only Revert 时，Revert 的
//! B 是打了补丁的版本，它加回的行在 B→NEW 里看着像「带上去了」，其实基线 S 里本来就有。上面判出来的
//! hunk 同时满足三条才放过：
//!
//! - 它正好撤销了更早一个 Local-Only 提交的一处改动，增删的行两相对调（[`undoes_local_only`]）。
//!   这是正面的证据；只看「没发现不同」不行：相同的行连成一片时 git 会把改动滑到别处显示；
//! - L 在这一处的结果就是基线的样子：S→L 没有碰到它（[`restores_base`]），挡住挪了位置的块；
//! - 它撤销的不是功能提交的改动（[`undoes_feature`]）。`svn/base` 只在跟进时前进，那个功能可能已经
//!   提交到 SVN 上了，改回基线再提交等于在服务器上撤销它。
//!
//! 工作副本的 SVN BASE 比 `svn/base` 新时（`svn update` 之后还没跟进），S 不是这次提交的起点，
//! 钩子一处都不放过（[`base_is_current`]）。跟进侧认不出这种情况：它只有旧基线和最终的 NEW。
//!
//! 全程只读对象（读取走 libgit2 是本项目的既定分工），不写任何东西。
//!
//! # 误判方向
//!
//! 漏报（把泄漏判成没泄漏）是危险的方向：本地补丁会被一次静默跟进带过去。拿不准时一律给
//! `Unknown`，宁可多一条告警。

use crate::engine::svn_replay::ReplayCommit;
use crate::error::Result;
use git2::{DiffOptions, ObjectType, Oid, Patch, Repository, Tree};
use std::collections::BTreeSet;

/// 某条分支上一个 Local-Only commit 在某个文件里被带上服务器（或拿不准）的 hunk。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Leak {
    pub branch: String,
    /// Local-Only commit 的 OID。
    pub commit: String,
    pub subject: String,
    /// 仓库相对路径（`/` 分隔）。
    pub path: String,
    /// 至少一条；只列 Present / Unknown。
    pub hunks: Vec<HunkLeak>,
}

/// L 的一个 hunk，坐标与 `git diff -U0 B L` 的 hunk 头 `@@ -old_start,lines` 一致
/// （纯插入时 `old_start` 是插入点之前那一行、`lines` 为 0）。
///
/// 整文件的判定（二进制、L 删了文件且 NEW 也删了）没有行号可给，记为 `old_start = 0`、
/// `lines = 0`，与「从空文件新增」的 hunk 头 `@@ -0,0` 同形。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HunkLeak {
    pub old_start: u32,
    pub lines: u32,
    pub verdict: LeakVerdict,
    /// 这个 hunk 的第一行改动，给人辨认用（使用报告 9.4）：L 的第一条非空 `+` 行前面加 `+`；
    /// `+` 行全是空行或纯删除时，是 B 里被换掉的第一条非空行前面加 `-`。去掉首尾空白与 BOM，
    /// 控制字符换成空格，超过 [`PREVIEW_CHARS`] 个字符截断加 `…`。整文件判定、内容不是 UTF-8、
    /// 两边都只有空行时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// [`HunkLeak::preview`] 最多保留的字符数（不含前缀与 `…`）。
pub const PREVIEW_CHARS: usize = 60;

/// 一组行里第一条非空行的预览；见 [`HunkLeak::preview`]。全是空行时返回 `None`。
fn preview_of(sign: char, lines: &[&[u8]]) -> Option<String> {
    let mut texts = Vec::with_capacity(lines.len());
    for l in lines {
        // 有一行不是 UTF-8 就整段不给：同一个 hunk 里编码混用的可能很小，而按字节截出来的
        // 半个 GBK 字比没有预览更误导
        texts.push(std::str::from_utf8(l).ok()?);
    }
    // BOM 不是 White_Space，`trim` 去不掉；它在 GBK / 1252 里都编不出来
    let text = texts
        .iter()
        .map(|t| t.trim_start_matches('\u{FEFF}').trim())
        .find(|t| !t.is_empty())?;
    let mut out = String::with_capacity(text.len() + 4);
    out.push(sign);
    // 只有 CR 换行的文件整个是一「行」，`\r` 和制表符原样进 stderr 会搅乱提交框里的排版
    out.extend(
        text.chars()
            .take(PREVIEW_CHARS)
            .map(|c| if c.is_control() { ' ' } else { c }),
    );
    if text.chars().nth(PREVIEW_CHARS).is_some() {
        out.push('…');
    }
    Some(out)
}

/// Absent（没泄漏）不输出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeakVerdict {
    /// L 的这个 hunk 原样出现在 NEW 的对应位置：已经上了服务器。
    Present,
    /// NEW 动过这一片，但对不上位置或比不了内容（二进制）：交给用户看。
    Unknown,
}

/// 对 `commits` 里每个 Local-Only commit，找出它改过、又在 `changed_paths` 里的路径上
/// 已经进了 `new_base` 的 hunk。
///
/// - 只看 `local_only` 的 commit；B 取它的第一个父提交（没有父提交时是空树）。
/// - `old_base` 是这条分支自己的旧基线（`commits` 的起点）：它里面已经有的内容不算带上去的。
/// - `changed_paths` 是本次跟进的外部变更集合（changed ∪ added ∪ removed），仓库相对路径。
/// - 结果按 `commits` 的顺序、同一 commit 内按路径排序。
pub fn local_only_leaks(
    repo: &str,
    branch: &str,
    commits: &[ReplayCommit],
    changed_paths: &BTreeSet<String>,
    old_base: &str,
    new_base: &str,
) -> Result<Vec<Leak>> {
    let mut out = Vec::new();
    if changed_paths.is_empty() || !commits.iter().any(|c| c.local_only) {
        return Ok(out);
    }
    let repo = Repository::open(repo)?;
    let old_tree = repo.find_commit(Oid::from_str(old_base)?)?.tree()?;
    let new_tree = repo.find_commit(Oid::from_str(new_base)?)?.tree()?;
    // 走到当前 commit 之前的提交
    let mut before: Vec<Before> = Vec::new();
    for c in commits {
        let commit = repo.find_commit(Oid::from_str(&c.oid)?)?;
        if !c.local_only {
            before.push(Before {
                commit,
                local_only: false,
            });
            continue;
        }
        let l_tree = commit.tree()?;
        let b_tree = match commit.parent_ids().next() {
            Some(p) => Some(repo.find_commit(p)?.tree()?),
            None => None,
        };
        for path in touched_paths(&repo, b_tree.as_ref(), &l_tree)? {
            if !changed_paths.contains(&path) {
                continue;
            }
            let b = entry(b_tree.as_ref(), &path);
            let l = entry(Some(&l_tree), &path);
            let n = entry(Some(&new_tree), &path);
            let s = entry(Some(&old_tree), &path);
            let edits = edits_before(&repo, &before, &path)?;
            if carries_nothing(b, l, n, Some(s), &edits) {
                continue;
            }
            let hunks = judge_sides(
                side_of_entry(&repo, b)?,
                side_of_entry(&repo, l)?,
                side_of_entry(&repo, n)?,
                Some(side_of_entry(&repo, s)?),
                &edits,
            )?;
            if !hunks.is_empty() {
                out.push(Leak {
                    branch: branch.to_string(),
                    commit: c.oid.clone(),
                    subject: c.subject.clone(),
                    path,
                    hunks,
                });
            }
        }
        before.push(Before {
            commit,
            local_only: true,
        });
    }
    Ok(out)
}

/// Check-commit 钩子用（C1h 计划 Task 4；分析 §6.13.4）：当前分支 `svn/base..HEAD` 里的
/// Local-Only commit，它们改过、又在这次提交里的文件，拿**磁盘上这一刻的内容**当 N 判定。
///
/// - `abs_paths` 是 TortoiseSVN 的 PATH（勾选的文件，正斜杠绝对路径，日志 H2）。仓库外的忽略。
///   路径比较大小写不敏感：TortoiseSVN 给的盘符、目录大小写不一定与 git 记录的一致。
/// - 用了「提交后恢复」时，磁盘上就是用户删过本地改动之后的版本（日志 H5），正好是要提交的内容。
/// - 只读：git2 读对象，`std::fs` 读磁盘，不起 git 进程、不写任何东西。分支上没有 Local-Only
///   commit 时只多一次 revwalk，不读文件。
/// - `svn/base` 不存在、HEAD 读不出来：报错，由钩子放行（fail-open）。
pub fn local_only_leaks_on_disk(repo: &str, abs_paths: &[String]) -> Result<Vec<Leak>> {
    use crate::engine::graph::parse_local_only;
    use crate::engine::svn_config::BASELINE_BRANCH;
    use crate::engine::tsvn_hook_cli::to_repo_relative;
    use std::collections::BTreeMap;

    let wanted: BTreeSet<String> = abs_paths
        .iter()
        .filter_map(|p| to_repo_relative(repo, p))
        .map(|p| p.to_lowercase())
        .collect();
    let mut out = Vec::new();
    if wanted.is_empty() {
        return Ok(out);
    }
    let git = Repository::open(repo)?;
    let head = git.head()?;
    let branch = head.shorthand().unwrap_or("HEAD").to_string();
    let head_oid = head.peel_to_commit()?.id();
    let base = git
        .revparse_single(&format!("refs/heads/{BASELINE_BRANCH}"))?
        .peel_to_commit()?;
    let s_tree = base.tree()?;
    let mut walk = git.revwalk()?;
    walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::REVERSE)?;
    walk.push(head_oid)?;
    walk.hide(base.id())?;
    // 同一路径的磁盘内容只读一次
    let mut disk: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    // 走到当前 commit 之前的提交
    let mut before: Vec<Before> = Vec::new();
    for oid in walk {
        let commit = git.find_commit(oid?)?;
        if !parse_local_only(&String::from_utf8_lossy(commit.message_bytes())) {
            before.push(Before {
                commit,
                local_only: false,
            });
            continue;
        }
        let l_tree = commit.tree()?;
        let b_tree = match commit.parent_ids().next() {
            Some(p) => Some(git.find_commit(p)?.tree()?),
            None => None,
        };
        for path in touched_paths(&git, b_tree.as_ref(), &l_tree)? {
            if !wanted.contains(&path.to_lowercase()) {
                continue;
            }
            if !disk.contains_key(&path) {
                let bytes = match std::fs::read(std::path::Path::new(repo).join(&path)) {
                    Ok(b) => Some(b),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => return Err(e.into()),
                };
                disk.insert(path.clone(), bytes);
            }
            let n_bytes = disk[&path].as_deref();
            let b = entry(b_tree.as_ref(), &path);
            let l = entry(Some(&l_tree), &path);
            let s = entry(Some(&s_tree), &path);
            let s = base_is_current(repo, base.id(), &path, s.is_some()).then_some(s);
            // 按 oid 比，所以二进制文件也成立（混合仓库不做行尾转换，磁盘字节就是 blob 内容）
            let n = match n_bytes {
                Some(bytes) => Some((
                    Oid::hash_object(ObjectType::Blob, bytes)?,
                    Some(ObjectType::Blob),
                )),
                None => None,
            };
            let edits = edits_before(&git, &before, &path)?;
            if carries_nothing(b, l, n, s, &edits) {
                continue;
            }
            let hunks = judge_sides(
                side_of_entry(&git, b)?,
                side_of_entry(&git, l)?,
                side_of_bytes(n_bytes),
                match s {
                    Some(s) => Some(side_of_entry(&git, s)?),
                    None => None,
                },
                &edits,
            )?;
            if !hunks.is_empty() {
                out.push(Leak {
                    branch: branch.clone(),
                    commit: oid_string(&commit),
                    subject: commit.summary().unwrap_or_default().to_string(),
                    path,
                    hunks,
                });
            }
        }
        before.push(Before {
            commit,
            local_only: true,
        });
    }
    Ok(out)
}

fn oid_string(c: &git2::Commit) -> String {
    c.id().to_string()
}

/// 给 TortoiseSVN 提交框显示的拦截说明（日志 H3：只显示 stderr，`\n` 换行）。
///
/// `keep_preview` 决定某条预览进不进消息。钩子拿它滤掉线程代码页编不出来的预览：源码里的
/// emoji、GBK 之外的字会让整条中文消息退回英文版，预览本身也只剩 `?`（PR 158 review 第 1 条）。
/// 是否退回英文只该取决于模板、路径与标题。
pub fn leak_message(leaks: &[Leak], keep_preview: &dyn Fn(&str) -> bool) -> String {
    let mut s = String::from("jkk：这些文件里有 Local-Only 补丁，提交会把它带上服务器：\n");
    for leak in leaks {
        for h in &leak.hunks {
            let at = if h.old_start == 0 && h.lines == 0 {
                "整个文件".to_string()
            } else {
                format!("第 {} 行起", h.old_start)
            };
            let maybe = match h.verdict {
                LeakVerdict::Present => "",
                LeakVerdict::Unknown => "（可能）",
            };
            s.push_str(&format!(
                "  {}：{at}{maybe}，来自「{}」\n",
                leak.path, leak.subject
            ));
            push_preview(&mut s, h, keep_preview);
        }
    }
    s.push_str("取消勾选这些文件，或用「提交后恢复」删掉这些改动再提交。");
    s
}

/// 拦截说明里 hunk 那一行下面的预览行（两种语言共用）。
fn push_preview(s: &mut String, h: &HunkLeak, keep: &dyn Fn(&str) -> bool) {
    if let Some(p) = h.preview.as_deref().filter(|p| keep(p)) {
        s.push_str("    ");
        s.push_str(p);
        s.push('\n');
    }
}

/// [`leak_message`] 的英文版，逐条对应。钩子的线程代码页装不下中文时发它（2026-11-11 使用
/// 报告：系统 locale 中文、区域格式 en-CA 的机器上线程代码页是 1252，中文提示全成了 `?`）。
/// 路径与 commit 标题原样保留，它们本身是中文时照样会丢字，但模板读得懂。
pub fn leak_message_en(leaks: &[Leak], keep_preview: &dyn Fn(&str) -> bool) -> String {
    let mut s = String::from(
        "jkk: these files contain Local-Only patches; committing would upload them to the server:\n",
    );
    for leak in leaks {
        for h in &leak.hunks {
            let at = if h.old_start == 0 && h.lines == 0 {
                "whole file".to_string()
            } else {
                format!("line {} onward", h.old_start)
            };
            let maybe = match h.verdict {
                LeakVerdict::Present => "",
                LeakVerdict::Unknown => " (possibly)",
            };
            s.push_str(&format!(
                "  {}: {at}{maybe}, from commit \"{}\"\n",
                leak.path, leak.subject
            ));
            push_preview(&mut s, h, keep_preview);
        }
    }
    s.push_str(
        "Uncheck these files, or use \"Restore after commit\" to drop these changes before committing.",
    );
    s
}

/// 树里某个路径的条目：(OID, 对象类型)。`filemode` 不参与判定：只改 mode 的泄漏
/// 不在 F3 的范围内（见日志 Task 7「遗留风险」）。
type Entry = Option<(Oid, Option<ObjectType>)>;

fn entry(tree: Option<&Tree>, path: &str) -> Entry {
    let e = tree?.get_path(std::path::Path::new(path)).ok()?;
    Some((e.id(), e.kind()))
}

/// L 相对 B 改过的文件路径（增、删、改；不做改名检测——改名在这里就是一删一增）。
fn touched_paths(repo: &Repository, b: Option<&Tree>, l: &Tree) -> Result<Vec<String>> {
    let diff = repo.diff_tree_to_tree(b, Some(l), None)?;
    let mut paths = Vec::new();
    for d in diff.deltas() {
        // 删除只有 old_file，其余以 new_file 为准
        let f = if d.new_file().exists() {
            d.new_file()
        } else {
            d.old_file()
        };
        if let Some(p) = f.path_bytes() {
            paths.push(String::from_utf8_lossy(p).into_owned());
        }
    }
    Ok(paths)
}

/// 整文件的判定结果（见 [`HunkLeak`] 的约定）。
fn whole_file(verdict: LeakVerdict) -> Vec<HunkLeak> {
    vec![HunkLeak {
        old_start: 0,
        lines: 0,
        verdict,
        preview: None,
    }]
}

/// 一侧文件的样子。`Binary` 也包括 gitlink 等非 blob：按行比不了。
enum Side {
    Absent,
    Binary,
    Text(Vec<u8>),
}

fn side_of_entry(repo: &Repository, e: Entry) -> Result<Side> {
    let Some((oid, kind)) = e else {
        return Ok(Side::Absent);
    };
    if kind != Some(ObjectType::Blob) {
        return Ok(Side::Binary);
    }
    let blob = repo.find_blob(oid)?;
    Ok(if blob.is_binary() {
        Side::Binary
    } else {
        Side::Text(blob.content().to_vec())
    })
}

/// 磁盘上的 N：前 8000 字节里有 NUL 就当二进制。B、L 用 libgit2 的 `is_binary`，判据比这里
/// 宽（1.9.6 的 `git_str_is_binary` 还看 UTF-16/32 BOM 与不可打印字符的比例），同一份内容两侧
/// 可能分类不同；任一侧是二进制都判 `Unknown`，所以分歧的代价只是多拦一次，用户点
/// Proceed anyway 即可。
fn side_of_bytes(b: Option<&[u8]>) -> Side {
    match b {
        None => Side::Absent,
        Some(b) if b.iter().take(8000).any(|c| *c == 0) => Side::Binary,
        Some(b) => Side::Text(b.to_vec()),
    }
}

/// 当前 commit 之前的一个提交。
struct Before<'r> {
    commit: git2::Commit<'r>,
    local_only: bool,
}

/// 更早的一个提交对某个文件的改动。
struct Edit {
    local_only: bool,
    old: Side,
    new: Side,
}

/// `before` 里改过 `path` 的提交各自的改动。
fn edits_before(repo: &Repository, before: &[Before], path: &str) -> Result<Vec<Edit>> {
    let mut out = Vec::new();
    for c in before {
        let old = match c.commit.parent_ids().next() {
            Some(p) => entry(Some(&repo.find_commit(p)?.tree()?), path),
            None => None,
        };
        let new = entry(Some(&c.commit.tree()?), path);
        if old != new {
            out.push(Edit {
                local_only: c.local_only,
                old: side_of_entry(repo, old)?,
                new: side_of_entry(repo, new)?,
            });
        }
    }
    Ok(out)
}

/// `svn/base` 里的 `path` 是不是工作副本此刻的 SVN BASE，也就是这次提交的起点。
///
/// `svn update` 或 TortoiseSVN 提交之后、跟进之前，BASE 比 `svn/base` 新。拿不准（wc.db 读不出来、
/// 基线没有记账、两边一个有一个没有）一律当不是。不在工作副本里就没有别的 BASE 可比，按 `svn/base`。
fn base_is_current(repo: &str, base: Oid, path: &str, in_base: bool) -> bool {
    let changed = match crate::engine::svn_wcdb::base_changed_rev(repo, path) {
        Ok(None) => return true,
        Ok(Some(changed)) => changed,
        Err(why) => {
            log::warn!("读不出工作副本的 BASE，泄漏判定不与基线比：{why}");
            return false;
        }
    };
    match changed {
        None => !in_base,
        Some(rev) => {
            in_base
                && crate::engine::svn_basemap::read_base_map(repo, &base.to_string())
                    .is_ok_and(|map| rev <= map.rev_of(path))
        }
    }
}

/// 不用比内容就知道 L 在这个路径上什么都没带上去。
///
/// - NEW 与 B 相同：NEW 没碰它；
/// - L 之前没有功能提交改过这个文件，并且 NEW 与基线 S 相同（这次提交没改它），或者 L 与 S 相同
///   （整文件 Revert，内容服务器上本来就有）。有功能提交时 S 可能落后于服务器，要逐个 hunk 看。
///
/// `s` 是 `None` 表示基线不能用来比（[`base_is_current`]）。
fn carries_nothing(b: Entry, l: Entry, n: Entry, s: Option<Entry>, edits: &[Edit]) -> bool {
    n == b || (edits.iter().all(|e| e.local_only) && s.is_some_and(|s| n == s || l == s))
}

fn judge_sides(
    b: Side,
    l: Side,
    n: Side,
    s: Option<Side>,
    edits: &[Edit],
) -> Result<Vec<HunkLeak>> {
    let (l, n) = match (l, n) {
        // L 删了文件：NEW 也删了才是「删除」泄漏；NEW 只是改了内容，删除没上去。
        // NEW 删了文件而 L 是改 / 增：L 的内容不可能在 NEW 里
        (Side::Absent, Side::Absent) => return Ok(whole_file(LeakVerdict::Present)),
        (Side::Absent, _) | (_, Side::Absent) => return Ok(Vec::new()),
        (l, n) => (l, n),
    };
    // 两侧都有、NEW 也改过。二进制：按行比不了
    let b = match b {
        // L 新增的文件：B 当空文件
        Side::Absent => Side::Text(Vec::new()),
        b => b,
    };
    let (Side::Text(b_bytes), Side::Text(l_bytes), Side::Text(n_bytes)) = (b, l, n) else {
        return Ok(whole_file(LeakVerdict::Unknown));
    };
    // 基线里没有这个文件：当空文件。基线是二进制、或者不能用来比：不据此放过任何 hunk
    let s_bytes = match s {
        Some(Side::Absent) => Some(Vec::new()),
        Some(Side::Text(t)) => Some(t),
        Some(Side::Binary) | None => None,
    };
    // S→L，绝大多数 L 没有命中，用到时才算
    let mut since_base: Option<Vec<Span>> = None;
    let l_hunks = spans(&b_bytes, &l_bytes)?;
    let n_hunks = spans(&b_bytes, &n_bytes)?;
    let b_lines: Vec<&[u8]> = b_bytes.split_inclusive(|c| *c == b'\n').collect();
    let l_lines: Vec<&[u8]> = l_bytes.split_inclusive(|c| *c == b'\n').collect();
    let n_lines: Vec<&[u8]> = n_bytes.split_inclusive(|c| *c == b'\n').collect();
    let mut out = Vec::new();
    for h in &l_hunks {
        // L 的 `+` 行：L 中从 new_start 起的 new_lines 行（new_lines = 0 时 new_start 无意义）
        let plus = if h.nc == 0 {
            &[][..]
        } else {
            slice(&l_lines, h.new_start as i64, h.nc as usize).unwrap_or(&[])
        };
        // L 的 `-` 行：B 中从 start 起的 oc 行
        let minus = slice(&b_lines, i64::from(h.start), h.oc as usize).unwrap_or(&[]);
        if let Some(verdict) = judge_hunk(h, &n_hunks, &n_lines, plus) {
            if let Some(s_bytes) = &s_bytes {
                let since_base = match &mut since_base {
                    Some(v) => v,
                    none => none.insert(spans(s_bytes, &l_bytes)?),
                };
                if restores_base(h, since_base)
                    && undoes_local_only(edits, plus, minus)?
                    && !undoes_feature(edits, plus, minus)?
                {
                    continue;
                }
            }
            // `+` 行没有可看的（纯删除、只改成空行）就退到 B 里被换掉的行
            let preview = preview_of('+', plus).or_else(|| preview_of('-', minus));
            out.push(HunkLeak {
                old_start: h.old_start,
                lines: h.oc,
                verdict,
                preview,
            });
        }
    }
    Ok(out)
}

/// 一个零上下文 hunk 在 B 中的位置。
struct Span {
    /// git 的 hunk 头原值（纯插入时是插入点之前那一行，可能是 0）。
    old_start: u32,
    /// B 中受影响的第一行（1 基）；B 侧区间是半开的 `[start, start + oc)`。
    /// 纯插入时区间为空，`start` 是插入点之后那一行。
    start: u32,
    oc: u32,
    nc: u32,
    new_start: u32,
}

impl Span {
    fn end(&self) -> u32 {
        self.start + self.oc
    }

    /// NEW 侧的半开区间（1 基），与 B 侧的 `start` / `end` 同一约定：纯删除时区间为空，
    /// 起点是删除处之后那一行。
    fn new_range(&self) -> (i64, i64) {
        let from = i64::from(self.new_start) + i64::from(self.nc == 0);
        (from, from + i64::from(self.nc))
    }
}

fn spans(old: &[u8], new: &[u8]) -> Result<Vec<Span>> {
    let mut opts = DiffOptions::new();
    // 上下文为 0、相邻 hunk 不合并：每个 hunk 只含真正改动的行，才能逐个比。
    // force_text：二进制在调用前已经排除，这里不让 libgit2 再按内容猜一次
    opts.context_lines(0).interhunk_lines(0).force_text(true);
    let patch = Patch::from_buffers(old, None, new, None, Some(&mut opts))?;
    let mut out = Vec::with_capacity(patch.num_hunks());
    for i in 0..patch.num_hunks() {
        let (h, _) = patch.hunk(i)?;
        let (os, oc) = (h.old_start(), h.old_lines());
        out.push(Span {
            old_start: os,
            start: if oc > 0 { os } else { os + 1 },
            oc,
            nc: h.new_lines(),
            new_start: h.new_start(),
        });
    }
    Ok(out)
}

/// 1 基起点、长度 `len` 的一段行；越界返回 `None`。
fn slice<'a, 'b>(lines: &'b [&'a [u8]], start: i64, len: usize) -> Option<&'b [&'a [u8]]> {
    let from = usize::try_from(start.checked_sub(1)?).ok()?;
    lines.get(from..from.checked_add(len)?)
}

/// L 的 hunk `h`（B→L）在 L 里的那几行，是不是与基线逐行相同：`since_base`（S→L）没有碰到它。
///
/// 碰到边界也算碰到：L 删掉的行、挪了位置的块，在 S→L 里就是紧贴着的一处纯删除或纯插入。例外是
/// 两边都没改变行数、只是相邻（功能改了紧邻的一行）：各改各的，没有藏着增删。
fn restores_base(h: &Span, since_base: &[Span]) -> bool {
    let (from, to) = h.new_range();
    !since_base.iter().any(|k| {
        let (kf, kt) = k.new_range();
        let adjacent = kf == to || kt == from;
        let in_place = h.oc == h.nc && k.oc == k.nc;
        kf <= to && from <= kt && !(adjacent && in_place)
    })
}

/// 一处改动里 (删掉的行, 加上的行)。
type Swap<'a> = (Vec<&'a [u8]>, Vec<&'a [u8]>);

/// 一个提交对这个文件的各处改动；有一侧是二进制时返回 `None`。
fn swaps(e: &Edit) -> Result<Option<Vec<Swap<'_>>>> {
    let (Some(old), Some(new)) = (text_of(&e.old), text_of(&e.new)) else {
        return Ok(None);
    };
    let old_lines: Vec<&[u8]> = old.split_inclusive(|c| *c == b'\n').collect();
    let new_lines: Vec<&[u8]> = new.split_inclusive(|c| *c == b'\n').collect();
    Ok(Some(
        spans(old, new)?
            .iter()
            .map(|k| {
                let removed = slice(&old_lines, i64::from(k.start), k.oc as usize);
                let added = slice(&new_lines, k.new_range().0, k.nc as usize);
                (
                    removed.unwrap_or(&[]).to_vec(),
                    added.unwrap_or(&[]).to_vec(),
                )
            })
            .collect(),
    ))
}

/// L 的 hunk 是不是正好撤销了更早某个 Local-Only 提交的一处改动：删的是它加的，加的是它删的，
/// 逐行相同。Revert 只撤了那一处的一部分、或者一次撤了相邻的几处时对不上，照旧报。
fn undoes_local_only(edits: &[Edit], plus: &[&[u8]], minus: &[&[u8]]) -> Result<bool> {
    let same = |a: &[&[u8]], b: &[&[u8]]| a.iter().map(|x| body(x)).eq(b.iter().map(|x| body(x)));
    for e in edits.iter().filter(|e| e.local_only) {
        let hit = swaps(e)?.is_some_and(|all| {
            all.iter()
                .any(|(removed, added)| same(removed, plus) && same(added, minus))
        });
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

/// L 的 hunk 有没有撤销某个功能提交的改动：删掉了它加的行，或者加回了它删的行。按行内容比，
/// 恰好有相同的行（`end`、`}`）时会多报，方向是安全的。有一侧是二进制时比不了，当作撤销了。
fn undoes_feature(edits: &[Edit], plus: &[&[u8]], minus: &[&[u8]]) -> Result<bool> {
    let shares = |a: &[&[u8]], b: &[&[u8]]| a.iter().any(|x| b.iter().any(|y| body(x) == body(y)));
    for e in edits.iter().filter(|e| !e.local_only) {
        let hit = swaps(e)?.is_none_or(|all| {
            all.iter()
                .any(|(removed, added)| shares(added, minus) || shares(removed, plus))
        });
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 没有这个文件时当空文件；二进制返回 `None`。
fn text_of(s: &Side) -> Option<&[u8]> {
    match s {
        Side::Absent => Some(&[]),
        Side::Binary => None,
        Side::Text(t) => Some(t),
    }
}

/// 判定 L 的一个 hunk `h`；`None` 表示没泄漏。规则与 W21 的原型（hunkcheck.pl）一致，
/// 只在纯删除上收紧（见下）。
fn judge_hunk(h: &Span, news: &[Span], n_lines: &[&[u8]], plus: &[&[u8]]) -> Option<LeakVerdict> {
    let (s, e) = (h.start, h.end());
    // B→NEW 在 h 之前累计的行数变化：把 h 的起点映射到 NEW
    let mut delta: i64 = 0;
    let mut overlap = false;
    let mut unknown = false;
    // 重叠的 NEW hunk 是否都落在 h 的区间里，以及它们的净行数变化（只给纯删除用）
    let mut contained = true;
    let mut net: i64 = 0;
    // 重叠的 NEW hunk 带进来的全部行
    let mut carried: Vec<&[u8]> = Vec::new();
    for k in news {
        let (ks, ke) = (k.start, k.end());
        let change = i64::from(k.nc) - i64::from(k.oc);
        // 同一插入点的两个纯插入不算「之前」：要拿来比内容
        let same_insert_point = k.oc == 0 && h.oc == 0 && ks == s;
        // 整个在 h 之前：算进偏移。它可能同时贴着 h 的上边界，所以不能就此跳过下面的重叠判断
        let before = ke <= s && !same_insert_point;
        if before {
            delta += change;
        }
        // 有一侧是纯插入（区间为空）时，碰到边界也算重叠
        let ov = if h.oc == 0 || k.oc == 0 {
            ks <= e && s <= ke
        } else {
            ks < e && s < ke
        };
        // L 纯删除、NEW 只在边界上插行：这几行还在 NEW 里，没有什么可比的
        let beside_deletion = plus.is_empty() && k.oc == 0 && (ks == s || ks == e);
        if !ov || beside_deletion {
            continue;
        }
        overlap = true;
        if !before && ks < s && k.nc != k.oc {
            // NEW 从更早的地方开始改，并改变了行数：h 的起点落在 NEW 里哪一行说不准
            unknown = true;
        }
        if ks < s || ke > e {
            contained = false;
        }
        net += change;
        if k.nc > 0 {
            carried.extend(slice(n_lines, i64::from(k.new_start), k.nc as usize).unwrap_or(&[]));
        }
    }
    if !overlap {
        return None;
    }
    if unknown {
        return Some(LeakVerdict::Unknown);
    }
    if plus.is_empty() {
        // 纯删除：原型拿空的 `+` 行去比，永远相等，NEW 把这几行改成别的也会判成泄漏。
        // 这里要求 NEW 的改动都在 h 的区间内、且净删掉的正好是这几行；其余拿不准
        return Some(if contained && i64::from(h.oc) + net == 0 {
            LeakVerdict::Present
        } else {
            LeakVerdict::Unknown
        });
    }
    if slice(n_lines, i64::from(s) + delta, plus.len()) == Some(plus) {
        return Some(LeakVerdict::Present);
    }
    // 映射位置对不上不等于没泄漏。按条消费：`+` 里有两条相同的行、NEW 只带上去一条时是半个 hunk
    let hits = plus.iter().filter(|l| take(&mut carried, l)).count();
    if hits == 0 {
        None
    } else if hits == plus.len() {
        Some(LeakVerdict::Present)
    } else {
        Some(LeakVerdict::Unknown)
    }
}

/// 从 `pool` 里取走一条与 `line` 相同的行。行尾不算内容：文件末行没有换行、同一行换了行尾
/// 都是常见的形状，这里漏掉就是漏报。
fn take(pool: &mut Vec<&[u8]>, line: &[u8]) -> bool {
    match pool.iter().position(|l| body(l) == body(line)) {
        Some(i) => {
            pool.swap_remove(i);
            true
        }
        None => false,
    }
}

fn body(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

// ── 暂存的改动是否已经在 SVN 上（2026-11-11 使用报告第 4 节，方案 C）─────────────

/// OLD → 暂存的改动块（零上下文 hunk）里，有几处已经原样在 NEW 里。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageTally {
    pub present: usize,
    pub total: usize,
}

/// 跟进拼索引时三方合并冲突、保不住的暂存（`lost`），它的每处改动在 NEW 里有没有。
///
/// # 误判方向与泄漏相反
///
/// 泄漏判定把拿不准的算 `Present`（宁可多一条告警），这里的「在」会把红色的「丢失的暂存」降成灰色，
/// 误判成「在」就是把真丢了的内容藏起来，所以不复用 [`judge_hunk`]：它在映射位置对不上时逐行到
/// NEW 的改动里去找，`end`、`}` 这种行到处都是。一处改动 h（OLD 的 `[s, e)` 换成 `+` 行）只在
/// 下面全部成立时算在：
///
/// 1. NEW 动过这一片：有 OLD→NEW 的 hunk 与 h 重叠（纯插入碰到边界也算）。没动过就是没有。
/// 2. 取这些重叠 hunk 与 h 的并集区域，算出它在 NEW 里的那一段：`+` 行**按顺序、连续地**出现在
///    这一段里（逐字节，行尾也比）。只在这一段里找，不到全文里找。
/// 3. h 删掉的行，NEW 那一段里不比暂存同一片区域里更多：删除也要已经在 NEW 里。
/// 4. 与 h 重叠的 NEW hunk 不再与暂存的别的 hunk 重叠。每处单独去同一段 NEW 里找，同一行会被
///    认领两次（独立 review M1：暂存两处各加 `foo`，NEW 只加了一处），合起来判又说不准，一律不算。
///
/// 只比文本。调用方负责二进制、删除、mode 之类的整文件情形。
pub fn stage_hunks_in_new(base: &[u8], staged: &[u8], new: &[u8]) -> Result<StageTally> {
    let s_hunks = spans(base, staged)?;
    let n_hunks = spans(base, new)?;
    fn lines(b: &[u8]) -> Vec<&[u8]> {
        b.split_inclusive(|c| *c == b'\n').collect()
    }
    let (b, s, n) = (lines(base), lines(staged), lines(new));
    let shared: Vec<bool> = n_hunks
        .iter()
        .map(|k| s_hunks.iter().filter(|h| overlaps(h, k)).count() > 1)
        .collect();
    let present = s_hunks
        .iter()
        .filter(|h| {
            let alone = n_hunks
                .iter()
                .zip(&shared)
                .all(|(k, shared)| !(*shared && overlaps(h, k)));
            alone && hunk_in_new(h, &n_hunks, &b, &s, &n)
        })
        .count();
    Ok(StageTally {
        present,
        total: s_hunks.len(),
    })
}

/// OLD 里的两段改动重叠。有一侧是纯插入（区间为空）时，碰到边界也算。
fn overlaps(h: &Span, k: &Span) -> bool {
    let (hs, he, ks, ke) = (h.start, h.end(), k.start, k.end());
    if h.oc == 0 || k.oc == 0 {
        ks <= he && hs <= ke
    } else {
        ks < he && hs < ke
    }
}

fn hunk_in_new(h: &Span, news: &[Span], b: &[&[u8]], s: &[&[u8]], n: &[&[u8]]) -> bool {
    let (hs, he) = (h.start, h.end());
    // 纯删除时 `new_start` 可能是 0，不拿它取行
    let plus = if h.nc == 0 {
        &[][..]
    } else {
        match slice(s, i64::from(h.new_start), h.nc as usize) {
            Some(p) => p,
            None => return false,
        }
    };
    let Some(minus) = slice(b, i64::from(hs), h.oc as usize) else {
        return false;
    };
    // 并集区域之前 NEW 的累计行数变化，与并集区域内 NEW 的行数变化
    let (mut delta, mut net) = (0i64, 0i64);
    let (mut us, mut ue) = (hs, he);
    let mut overlap = false;
    for k in news {
        let (ks, ke) = (k.start, k.end());
        let change = i64::from(k.nc) - i64::from(k.oc);
        if overlaps(h, k) {
            overlap = true;
            us = us.min(ks);
            ue = ue.max(ke);
            net += change;
        } else if ke <= hs {
            delta += change;
        }
    }
    if !overlap {
        return false;
    }
    let Ok(len) = usize::try_from(i64::from(ue - us) + net) else {
        return false;
    };
    let Some(region) = slice(n, i64::from(us) + delta, len) else {
        return false;
    };
    if !plus.is_empty() && !region.windows(plus.len()).any(|w| w == plus) {
        return false;
    }
    // 暂存在同一片区域里的样子：OLD[us, hs) + `+` 行 + OLD[he, ue)
    let (Some(left), Some(right)) = (
        slice(b, i64::from(us), (hs - us) as usize),
        slice(b, i64::from(he), (ue - he) as usize),
    ) else {
        return false;
    };
    let count = |pool: &[&[u8]], line: &[u8]| pool.iter().filter(|l| **l == line).count();
    minus.iter().all(|line| {
        count(region, line) <= count(left, line) + count(plus, line) + count(right, line)
    })
}
