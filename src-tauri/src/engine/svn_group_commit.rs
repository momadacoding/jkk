//! 按组提交到 SVN（设计 `2026-12-17-svn-group-commit-design.md`；计划 PR1）。
//!
//! 选一组本地提交 S（commit 说明前缀 `[组名]` 由前端分组），只把 S 改到的文件 F 提交到 SVN：
//! 磁盘先写成「基线 + S」（T），`svn commit` 这几个文件，再写回完整内容。同一文件里别的组（U）的
//! 改动留在磁盘和分支上，之后的跟进把 U 重放到新基线上。
//!
//! 本模块的前半（这里）只读：列候选提交、在对象层算 T 和 F，不碰磁盘、不发 SVN 写命令。

use crate::engine::git_cli::{run_git, run_git_code, run_git_stdin};
use crate::engine::svn_attributes::has_eol_rule;
use crate::engine::svn_baseline::hash_blob_dry;
use crate::engine::svn_basemap::read_base_map;
use crate::engine::svn_cli::run_svn_targets;
use crate::engine::svn_config::{read_config, BASELINE_BRANCH};
use crate::engine::svn_follow::attached_branch;
use crate::engine::svn_journal;
use crate::engine::svn_lock;
use crate::engine::svn_pristine::{cat_base, BaseContent};
use crate::engine::svn_replay::{
    commits_between, no_resolved, no_superseded, replay_onto, ReplayCodes, ReplayCommit,
    ReplayOpts, ReplayOutcome,
};
use crate::engine::svn_scope::WScope;
use crate::engine::svn_sync_check::check_git_idle;
use crate::engine::svn_sync_check::rev_parse;
use crate::engine::svn_wc::peg_safe;
use crate::engine::svn_xml::{parse_info, parse_out_of_date, parse_status_entries};
use crate::error::{GitError, Result};
use crate::vcs::{detect_repo_kind, RepoKind};
use std::collections::{BTreeMap, BTreeSet};

/// 按组提交在对象层重放 S 用的错误码。
pub const GROUP_CODES: ReplayCodes = ReplayCodes {
    conflict: "svn_group_conflict",
    too_old: "svn_group_git_too_old",
    too_old_message: "按组提交要在对象层重放这一组的提交，需要 git 2.40 或更新的版本\
                      （`git merge-tree --merge-base`）。请升级 git，或用 TortoiseSVN 提交。",
    failed: "svn_group_failed",
};

/// `svn/base..HEAD` 里的一个本地提交，前端据此分组。顺序从旧到新。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCandidate {
    pub oid: String,
    /// 说明首行原文（含 `[组名]` 前缀）。
    pub summary: String,
    pub local_only: bool,
    /// merge commit 不能单独重放，前端置灰。
    pub merge: bool,
}

/// 基线与 HEAD。HEAD 必须包含基线：不包含时 `svn/base..HEAD` 里会混进不是本分支的东西，
/// 算出来的 F 也不可信。
pub(crate) struct Ends {
    pub baseline: String,
    pub head: String,
}

pub(crate) fn ends(repo: &str) -> Result<Ends> {
    if detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库。",
        ));
    }
    let baseline = rev_parse(repo, &format!("refs/heads/{BASELINE_BRANCH}"))?;
    let head = rev_parse(repo, "HEAD")?;
    let (code, _) = run_git_code(repo, &["merge-base", "--is-ancestor", &baseline, &head])?;
    match code {
        0 => Ok(Ends { baseline, head }),
        1 => Err(GitError::new(
            "svn_group_behind_baseline",
            format!(
                "当前分支还没有接到最新的 `{BASELINE_BRANCH}` 上，算不出这一组改了什么。\
                 请先跟进或更新，再按组提交。什么都没有改动。"
            ),
        )),
        _ => Err(GitError::new(
            "svn_group_behind_baseline",
            format!("查不出当前分支是否包含最新基线（git 退出 {code}），这里停下。"),
        )),
    }
}

/// 列出 `svn/base..HEAD` 的提交（从旧到新）。只读。
pub fn group_candidates(repo: &str) -> Result<Vec<GroupCandidate>> {
    let e = ends(repo)?;
    Ok(commits_between(repo, &e.baseline, &e.head, &GROUP_CODES)?
        .into_iter()
        .map(|c| GroupCandidate {
            merge: c.parents.len() > 1,
            oid: c.oid,
            summary: c.subject,
            local_only: c.local_only,
        })
        .collect())
}

/// 基线到 T 之间一个文件的变化（`git diff --name-status --no-renames` 的一行）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    /// `A` / `M` / `D` / `T`（类型变化）。
    pub status: String,
    /// 仓库相对、正斜杠。
    pub path: String,
}

/// [`compute_target`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// `tip` 是重放出来的 commit（只是对象，没有 ref 指着）。`changes` 是基线到 `tip` 的变化，可能为空。
    Tree {
        tip: String,
        tree: String,
        changes: Vec<Change>,
    },
    /// L0：S 自己按顺序重放到基线上就冲突了（S 依赖 U 加的行，或与 U 改了相邻的行）。
    Conflict { commit: String, files: Vec<String> },
}

/// 按原顺序把 `selected` 重放到 `baseline` 上，算出 T 和 F。**不写 ref、不碰磁盘与索引。**
///
/// `selected` 必须非空、都在 `baseline..head` 里、不是仅本地、不是 merge commit；违反任何一条都是
/// 错误（前端不会给出这样的选择，给出了说明状态已经变了）。顺序以分支上的顺序为准，不以传入顺序。
pub fn compute_target(
    repo: &str,
    baseline: &str,
    head: &str,
    selected: &[String],
) -> Result<Target> {
    if selected.is_empty() {
        return Err(GitError::new(
            "svn_group_empty_selection",
            "没有选中任何提交。",
        ));
    }
    let all = commits_between(repo, baseline, head, &GROUP_CODES)?;
    let wanted: BTreeSet<&str> = selected.iter().map(String::as_str).collect();
    let known: BTreeSet<&str> = all.iter().map(|c| c.oid.as_str()).collect();
    let unknown: Vec<&str> = wanted.difference(&known).copied().collect();
    if !unknown.is_empty() {
        return Err(GitError::new(
            "svn_group_unknown_commit",
            format!(
                "选中的提交不在当前分支的基线之后：{}。分支可能刚被改写过，请重新打开按组提交。",
                unknown.join("、")
            ),
        ));
    }
    let picks: Vec<ReplayCommit> = all
        .into_iter()
        .filter(|c| wanted.contains(c.oid.as_str()))
        .collect();
    if let Some(c) = picks.iter().find(|c| c.local_only) {
        return Err(GitError::new(
            "svn_group_local_only",
            format!("`{}` 标了「仅本地」，不能提交到 SVN。", c.subject),
        ));
    }
    if let Some(c) = picks.iter().find(|c| c.parents.len() != 1) {
        return Err(GitError::new(
            "svn_group_merge_commit",
            format!(
                "`{}` 是 merge commit，不能单独按组提交。请用 TortoiseSVN 提交。",
                c.subject
            ),
        ));
    }

    let opts = ReplayOpts {
        drop_empty: true,
        superseded: &no_superseded,
        resolved: &no_resolved,
        codes: GROUP_CODES,
    };
    match replay_onto(repo, baseline, &picks, &opts, &mut BTreeMap::new())? {
        ReplayOutcome::Conflict { at, files, .. } => Ok(Target::Conflict { commit: at, files }),
        ReplayOutcome::Done { tip, .. } => {
            let tree = rev_parse(repo, &format!("{tip}^{{tree}}"))?;
            let changes = diff_changes(repo, baseline, &tip)?;
            Ok(Target::Tree { tip, tree, changes })
        }
    }
}

/// `a` 到 `b` 的逐文件变化，不认改名（改名在 v1 是删除 + 新增，删除由预检拒绝）。
fn diff_changes(repo: &str, a: &str, b: &str) -> Result<Vec<Change>> {
    let out = run_git(
        repo,
        &["diff", "--name-status", "--no-renames", "-z", a, b, "--"],
    )?;
    let mut it = out.split('\0').filter(|s| !s.is_empty());
    let mut changes = Vec::new();
    while let Some(status) = it.next() {
        let Some(path) = it.next() else {
            return Err(GitError::new(
                GROUP_CODES.failed,
                format!("读不懂 git diff 的输出：状态 `{status}` 后面没有路径"),
            ));
        };
        changes.push(Change {
            status: status.to_string(),
            path: path.to_string(),
        });
    }
    Ok(changes)
}

/// `treeish` 里 `paths` 各自的 blob（没有的路径不在结果里）。`paths` 为空时不起 git：
/// 空 pathspec 等于「全部」（AGENTS.md §6.2）。路径按字面匹配，不当通配符。
pub(crate) fn blobs_at(
    repo: &str,
    treeish: &str,
    paths: &[String],
) -> Result<BTreeMap<String, String>> {
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut args: Vec<String> = vec![
        "--literal-pathspecs".into(),
        "ls-tree".into(),
        "-r".into(),
        "-z".into(),
        "--full-tree".into(),
        treeish.into(),
        "--".into(),
    ];
    args.extend(paths.iter().cloned());
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run_git(repo, &argv)?;
    let mut map = BTreeMap::new();
    for rec in out.split('\0').filter(|s| !s.is_empty()) {
        // `<mode> SP <type> SP <oid> TAB <path>`
        let (meta, path) = rec.split_once('\t').ok_or_else(|| {
            GitError::new(
                GROUP_CODES.failed,
                format!("读不懂 ls-tree 的输出：{rec:?}"),
            )
        })?;
        let mut f = meta.split(' ');
        let (Some(_mode), Some(kind), Some(oid)) = (f.next(), f.next(), f.next()) else {
            return Err(GitError::new(
                GROUP_CODES.failed,
                format!("读不懂 ls-tree 的输出：{rec:?}"),
            ));
        };
        if kind == "blob" {
            map.insert(path.to_string(), oid.to_string());
        }
    }
    Ok(map)
}

// —— 预检（只读）——

/// F 里的一个文件：要提交的内容（T 里的 blob）与提交前磁盘上应当是的内容（HEAD 里的 blob）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupFile {
    pub path: String,
    /// `A`（新增）或 `M`（修改）。删除、改名在 v1 由预检拒绝，不会出现在这里。
    pub status: String,
    pub head_blob: String,
    pub target_blob: String,
}

/// 拦住提交的原因。前端逐条显示；`BaselineBehind` 旁边给「先跟进」。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Blocker {
    /// L0：S 单独放到基线上冲突（依赖 U 加的行，或与 U 改了相邻的行）。
    #[serde(rename_all = "camelCase")]
    TextConflict { commit: String, files: Vec<String> },
    /// 这一组没有净改动。
    NoChanges,
    /// 删除、改名、类型变化，或之后的提交删掉了它：v1 不支持，用 TortoiseSVN。
    Unsupported { files: Vec<String> },
    /// 不在白名单里（多半是 `git add -f` 加进来的）。
    OutsideWhitelist { files: Vec<String> },
    /// 磁盘内容 ≠ HEAD：有没提交进 git 的改动。
    Dirty { files: Vec<String> },
    /// 基线与工作副本对不上（TortoiseSVN 刚更新或提交过、跟进还没跑）。先跟进再来。
    BaselineBehind { files: Vec<String> },
    /// 服务器上有更新（同事改过）：TortoiseSVN 在这里同样会失败。先更新这几个文件。
    Stale { files: Vec<String> },
    /// 仓库没装换行规则：写文件与核对磁盘都依赖它。
    EolRuleMissing,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCommitPreview {
    pub baseline_oid: String,
    pub head: String,
    pub branch: String,
    /// 有 L0 冲突时没有。
    pub target_tree: Option<String>,
    pub files: Vec<GroupFile>,
    /// 空 = 可以提交。
    pub blockers: Vec<Blocker>,
}

/// 预检（设计 §4.2）。**只读**：不写磁盘、不动 ref、不发 SVN 写命令；`svn status -u` 会连服务器。
///
/// 便宜的先查、走网络的最后查。有阻断时仍尽量把能查的都查完，一次告诉用户全部原因；L0 冲突之后
/// 没有 T，后面的检查都无从谈起，直接返回。
pub fn preview_group_commit(repo: &str, selected: &[String]) -> Result<GroupCommitPreview> {
    svn_lock::assert_not_syncing(repo)?;
    if svn_journal::read(repo)?.is_some() {
        return Err(GitError::new(
            "svn_group_unfinished",
            "上一次同步还没有收尾。请先在顶部横幅上处理它，再按组提交。",
        ));
    }
    let e = ends(repo)?;
    check_git_idle(repo, "svn_group_git_busy", "按组提交")?;
    let branch = attached_branch(repo)?;
    let mut preview = GroupCommitPreview {
        baseline_oid: e.baseline.clone(),
        head: e.head.clone(),
        branch,
        target_tree: None,
        files: Vec::new(),
        blockers: Vec::new(),
    };
    if !has_eol_rule(repo) {
        preview.blockers.push(Blocker::EolRuleMissing);
    }
    let (tree, changes) = match compute_target(repo, &e.baseline, &e.head, selected)? {
        Target::Conflict { commit, files } => {
            preview
                .blockers
                .push(Blocker::TextConflict { commit, files });
            return Ok(preview);
        }
        Target::Tree { tree, changes, .. } => (tree, changes),
    };
    preview.target_tree = Some(tree.clone());
    if changes.is_empty() {
        preview.blockers.push(Blocker::NoChanges);
        return Ok(preview);
    }

    let paths: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
    let head_blobs = blobs_at(repo, &e.head, &paths)?;
    let target_blobs = blobs_at(repo, &tree, &paths)?;
    let mut unsupported = Vec::new();
    for c in &changes {
        match (
            c.status.as_str(),
            head_blobs.get(&c.path),
            target_blobs.get(&c.path),
        ) {
            ("A" | "M", Some(h), Some(t)) => preview.files.push(GroupFile {
                path: c.path.clone(),
                status: c.status.clone(),
                head_blob: h.clone(),
                target_blob: t.clone(),
            }),
            // 删除、类型变化；或者 U 后来删掉了它（HEAD 里没有，写回时无从写起）
            _ => unsupported.push(c.path.clone()),
        }
    }
    if !unsupported.is_empty() {
        preview
            .blockers
            .push(Blocker::Unsupported { files: unsupported });
    }
    let cfg = read_config(repo)?;
    let inside = WScope::for_repo(repo, &cfg)?.filter(paths.iter().map(String::as_str))?;
    let outside: Vec<String> = paths
        .iter()
        .filter(|p| !inside.contains(*p))
        .cloned()
        .collect();
    if !outside.is_empty() {
        preview
            .blockers
            .push(Blocker::OutsideWhitelist { files: outside });
    }
    if !preview.blockers.is_empty() {
        // 结构上就提交不了：不再去问 SVN
        return Ok(preview);
    }

    let dirty = disk_differs(repo, &preview.files)?;
    if !dirty.is_empty() {
        preview.blockers.push(Blocker::Dirty { files: dirty });
    }
    let behind = baseline_behind(repo, &e.baseline, &preview.files)?;
    if !behind.is_empty() {
        preview
            .blockers
            .push(Blocker::BaselineBehind { files: behind });
    }
    let modified: Vec<String> = preview
        .files
        .iter()
        .filter(|f| f.status == "M")
        .map(|f| f.path.clone())
        .collect();
    let stale = out_of_date(repo, &modified)?;
    if !stale.is_empty() {
        preview.blockers.push(Blocker::Stale { files: stale });
    }
    Ok(preview)
}

/// 磁盘内容与 HEAD 不同的文件（含磁盘上没有的）。走 `git hash-object --stdin-paths`：按路径跑过滤器，
/// 与 `git add` 得到的 blob 一致（换行规则）。
pub(crate) fn disk_differs(repo: &str, files: &[GroupFile]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let present: Vec<&GroupFile> = files
        .iter()
        .filter(|f| {
            let on_disk = std::path::Path::new(repo).join(&f.path).is_file();
            if !on_disk {
                out.push(f.path.clone());
            }
            on_disk
        })
        .collect();
    if present.is_empty() {
        return Ok(out);
    }
    let input: String = present.iter().map(|f| format!("{}\n", f.path)).collect();
    let hashed = run_git_stdin(repo, &["hash-object", "--stdin-paths"], input.as_bytes())?;
    let disk: Vec<&str> = hashed.lines().map(str::trim).collect();
    if disk.len() != present.len() {
        return Err(GitError::new(
            GROUP_CODES.failed,
            "核对磁盘内容时 git hash-object 的输出行数对不上。什么都没有改动，请再试一次。",
        ));
    }
    for (f, d) in present.iter().zip(disk) {
        if d != f.head_blob {
            out.push(f.path.clone());
        }
    }
    out.sort();
    Ok(out)
}

/// 基线与工作副本对不上的文件（设计 §4.2 第 4 步）。
///
/// - 修改的文件：工作副本里这个文件的 revision（`svn info` 的 `entry@revision`，混合时逐文件不同）
///   要等于基线记的 revision；revision 相同时再比内容（`svn cat -r BASE` 按路径的过滤器算 blob，与
///   基线里的 blob 比）。只比 revision 不够：目录被复制回旧版本后，同一路径 revision 相同、内容不同。
/// - 新增的文件：工作副本里必须还没有受控的同名文件（基线里没有它，SVN 里却有，说明基线落后了）。
fn baseline_behind(repo: &str, baseline: &str, files: &[GroupFile]) -> Result<Vec<String>> {
    let map = read_base_map(repo, baseline)?;
    let mut behind = Vec::new();
    let modified: Vec<String> = files
        .iter()
        .filter(|f| f.status == "M")
        .map(|f| f.path.clone())
        .collect();
    if !modified.is_empty() {
        let pegged: Vec<String> = modified.iter().map(|p| peg_safe(p)).collect();
        let mut revs = std::collections::BTreeMap::new();
        for chunk in run_svn_targets(repo, &["info", "--xml", "--"], &pegged)? {
            for entry in parse_info(&chunk)? {
                revs.insert(entry.path.replace('\\', "/"), entry.revision);
            }
        }
        let base_blobs = blobs_at(repo, baseline, &modified)?;
        for p in &modified {
            let wc_rev = revs.get(p).copied();
            if wc_rev != Some(map.rev_of(p) as i64) {
                behind.push(p.clone());
                continue;
            }
            let same = match (cat_base(repo, p)?, base_blobs.get(p)) {
                (BaseContent::Bytes(b), Some(blob)) => hash_blob_dry(repo, p, &b)? == *blob,
                _ => false,
            };
            if !same {
                behind.push(p.clone());
            }
        }
    }
    let added: Vec<String> = files
        .iter()
        .filter(|f| f.status == "A")
        .map(|f| peg_safe(&f.path))
        .collect();
    // `-v`：不带它时没改过的受控文件不出现在输出里，会被误认成「还没受控」
    for chunk in run_svn_targets(
        repo,
        &["status", "-v", "--xml", "--depth=empty", "--"],
        &added,
    )? {
        for st in parse_status_entries(&chunk)? {
            if !matches!(st.item.as_str(), "unversioned" | "added" | "none") {
                behind.push(st.path);
            }
        }
    }
    behind.sort();
    behind.dedup();
    Ok(behind)
}

/// 服务器上比工作副本新的文件（`svn status -u`，连服务器）。`paths` 为空时不起进程。
fn out_of_date(repo: &str, paths: &[String]) -> Result<Vec<String>> {
    let pegged: Vec<String> = paths.iter().map(|p| peg_safe(p)).collect();
    let mut out = Vec::new();
    for chunk in run_svn_targets(
        repo,
        &[
            "status",
            "-u",
            "--xml",
            "--depth=empty",
            "--non-interactive",
            "--",
        ],
        &pegged,
    )? {
        out.extend(parse_out_of_date(&chunk)?);
    }
    out.sort();
    out.dedup();
    Ok(out)
}
