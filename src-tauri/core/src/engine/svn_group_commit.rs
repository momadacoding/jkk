//! 按组提交到 SVN（设计 `2026-12-17-svn-group-commit-design.md`；计划 PR1）。
//!
//! 选一组本地提交 S（commit 说明前缀 `[组名]` 由前端分组），只把 S 改到的文件 F 提交到 SVN：
//! 磁盘先写成「基线 + S」（T），`svn commit` 这几个文件，再写回完整内容。同一文件里别的组（U）的
//! 改动留在磁盘和分支上，之后的跟进把 U 重放到新基线上。
//!
//! 本模块的前半（这里）只读：列候选提交、在对象层算 T 和 F，不碰磁盘、不发 SVN 写命令。

use crate::engine::blob_export::filtered_bytes;
use crate::engine::git_cli::{run_git, run_git_bytes, run_git_code, run_git_env, run_git_stdin};
use crate::engine::svn_attributes::has_eol_rule;
use crate::engine::svn_baseline::hash_blob_dry;
use crate::engine::svn_basemap::read_base_map;
use crate::engine::svn_changelist;
use crate::engine::svn_cli::{run_svn_code, run_svn_targets};
use crate::engine::svn_config::{read_config, BASELINE_BRANCH};
use crate::engine::svn_follow::attached_branch;
use crate::engine::svn_group_luajit::Luajit;
use crate::engine::svn_group_names::{check_names, NameDependency, NamesInput};
use crate::engine::svn_group_parse::Unchecked;
use crate::engine::svn_group_record::{
    now_ms as record_now_ms, write_record, GroupRecord, RECORD_VERSION,
};
use crate::engine::svn_group_syntax::{check_syntax, SyntaxInput, SyntaxIssue};
use crate::engine::svn_journal::{self, Flow, GroupJournal, GroupJournalFile, Journal, Phase};
use crate::engine::svn_lock;
use crate::engine::svn_preflight::{find_operation_in_progress, svn_targets, InProgress};
use crate::engine::svn_pristine::{cat_base, BaseContent};
use crate::engine::svn_replay::{
    commits_between, no_resolved, no_superseded, replay_onto, ReplayCodes, ReplayCommit,
    ReplayOpts, ReplayOutcome,
};
use crate::engine::svn_restore_local_only::disk_hashes;
use crate::engine::svn_scope::WScope;
use crate::engine::svn_stage::{snapshot, stage, unstage};
use crate::engine::svn_sync_check::check_git_idle;
use crate::engine::svn_sync_check::list_paths;
use crate::engine::svn_sync_check::rev_parse;
use crate::engine::svn_sync_in::new_opid;
use crate::engine::svn_sync_out::{classify_commit_failure, commit_targets, CommitFailure};
use crate::engine::svn_sync_out_check::DeliverChange;
use crate::engine::svn_util::now_secs;
use crate::engine::svn_wc::{enumerate_wcs, peg_safe};
use crate::engine::svn_xml::{
    parse_info, parse_info_schedules, parse_out_of_date, parse_revprop_revs, parse_status_entries,
};
use crate::error::{GitError, Result};
use crate::vcs::{detect_repo_kind, RepoKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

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
    /// L1：拆开之后只含这一组改动的文件解析不了（HEAD 与基线版本都能解析）。
    SyntaxError { issues: Vec<SyntaxIssue> },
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
    /// L2 高置信：这一组新用到的名字只在留在本地的提交里定义。要用户勾「我确认没有依赖」才能提交，
    /// 提交时在锁内重算、逐条核对（[`GroupCommitExpect::acknowledged`]）。
    pub warnings: Vec<NameDependency>,
    /// L2 低置信：别处还有同名，多半无关。只提示，不用确认。
    pub hints: Vec<NameDependency>,
    /// L1 / L2 没查成的部分（LuaJIT 起不来、文件太大、语法有错所以没查名字……）。
    pub unchecked: Vec<Unchecked>,
    /// L1 用什么查的：`"luajit"` / `"treeSitter"` / `"notNeeded"`（F 里没有 `.lua` / `.cs`）。
    pub syntax_tool: String,
    /// L1 查过的文件数（`.lua` / `.cs`，且没进「没有检查」的）。
    pub syntax_checked: usize,
    /// 这个仓库配的 LuaJIT 路径，没配是 None。前端据此显示「设置 LuaJIT…」。
    pub luajit: Option<String>,
}

/// 预检（设计 §4.2）。**只读**：不写磁盘、不动 ref、不发 SVN 写命令；`svn status -u` 会连服务器。
///
/// 便宜的先查、走网络的最后查。有阻断时仍尽量把能查的都查完，一次告诉用户全部原因；L0 冲突之后
/// 没有 T，后面的检查都无从谈起，直接返回。
pub fn preview_group_commit(repo: &str, selected: &[String]) -> Result<GroupCommitPreview> {
    svn_lock::assert_not_syncing(repo)?;
    // 同 `preview_sync_out`：锁外跑 svn info / status / cat，期间开始的同步拿锁后等它读完
    // （独立 review 第 8 条）。锁内的 G0 直接调 `preview_inner`，不走这里
    let _read = svn_lock::background_read(repo)?;
    if svn_journal::read(repo)?.is_some() {
        return Err(unfinished());
    }
    preview_inner(repo, selected)
}

fn unfinished() -> GitError {
    GitError::new(
        "svn_group_unfinished",
        "上一次同步还没有收尾。请先在顶部横幅上处理它，再按组提交。",
    )
}

/// [`preview_group_commit`] 去掉「锁与 journal」两条：提交时在锁内重算（G0）也走这里。
fn preview_inner(repo: &str, selected: &[String]) -> Result<GroupCommitPreview> {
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
        warnings: Vec::new(),
        hints: Vec::new(),
        unchecked: Vec::new(),
        syntax_tool: "notNeeded".into(),
        syntax_checked: 0,
        luajit: None,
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
    preview.luajit = cfg.luajit.clone();
    let scope = WScope::for_repo(repo, &cfg)?;
    let inside = scope.filter(paths.iter().map(String::as_str))?;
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
    // L1 / L2（PR2）：只读、只在对象层，走网络之前做。有别的阻断也照查，一次告诉用户全部原因
    dependency_checks(
        repo,
        &e,
        &tree,
        selected,
        &mut preview,
        &|ps: &[String]| scope.filter(ps.iter().map(String::as_str)),
    )?;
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

/// L1（语法）与 L2（名字依赖）。只看 F 里在白名单内的 `.lua` / `.cs`。L1 有错时不跑 L2：拆开后解析不了的文件
/// 抽不出可靠的引用，而且用户先得处理 L1。
fn dependency_checks(
    repo: &str,
    e: &Ends,
    tree: &str,
    selected: &[String],
    preview: &mut GroupCommitPreview,
    inside: &dyn Fn(&[String]) -> Result<BTreeSet<String>>,
) -> Result<()> {
    let candidates: Vec<String> = preview
        .files
        .iter()
        .filter(|f| crate::engine::svn_group_parse::lang_of(&f.path).is_some())
        .map(|f| f.path.clone())
        .collect();
    let in_scope = inside(&candidates)?;
    let files: Vec<&GroupFile> = preview
        .files
        .iter()
        .filter(|f| in_scope.contains(&f.path))
        .collect();
    if files.is_empty() {
        return Ok(());
    }
    let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
    let base_blobs = blobs_at(repo, &e.baseline, &paths)?;
    let inputs: Vec<SyntaxInput> = files
        .iter()
        .map(|f| SyntaxInput {
            path: f.path.clone(),
            target: f.target_blob.clone(),
            head: Some(f.head_blob.clone()),
            base: base_blobs.get(&f.path).cloned(),
        })
        .collect();
    let lj = preview.luajit.clone().map(|path| Luajit { path });
    let syntax = check_syntax(repo, &inputs, lj.as_ref())?;
    preview.syntax_tool = syntax.tool.as_str().to_string();
    preview.syntax_checked = syntax.checked;
    preview.unchecked.extend(syntax.unchecked);
    if !syntax.issues.is_empty() {
        preview.blockers.push(Blocker::SyntaxError {
            issues: syntax.issues,
        });
        preview.unchecked.push(Unchecked {
            layer: "names".into(),
            reason: "语法有错，名字依赖没查".into(),
            files: Vec::new(),
        });
        return Ok(());
    }
    let names = check_names(
        repo,
        &NamesInput {
            baseline: &e.baseline,
            head: &e.head,
            target_tree: tree,
            files: &paths,
            selected,
            inside,
        },
    )?;
    preview.warnings = names.warnings;
    preview.hints = names.hints;
    preview.unchecked.extend(names.unchecked);
    Ok(())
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
            // `ignored`：父目录的 `svn:ignore` 命中了它，它照样还没受控。点名的 `svn add` 不看
            // 忽略规则（G1 照常登记）；当成「基线落后」的话「先跟进」永远消不掉（独立 review 第二轮第 2 条）
            if !matches!(
                st.item.as_str(),
                "unversioned" | "added" | "none" | "ignored"
            ) {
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

// —— 提交（设计 §4.3 G0–G5）与恢复（§4.4）——
//
// 不变量（设计 §8）：
// - 磁盘写入只发生在 F 上；写 T 之前核对磁盘 == HEAD，写回之前核对磁盘 == T，不等就不写。
// - 写回用写 T 之前磁盘上的原始字节（journal 的 `rawBlob`），一个字节都不变。
// - 「服务器上有没有这次提交」只认两样证据：`svn commit` 自己说的 `Committed revision N`，
//   或者服务器上带着本次 opid revprop 的 revision。工作副本的 revision 不算：崩溃之后用户可能用
//   TortoiseSVN 更新过，revision 照样会变；错认成「已提交」会让跟进拿 SVN 版本换掉 S。

/// 提交信息文件，相对仓库根（svn 的 cwd）。理由同 `svn_sync_out::MESSAGE_FILE`：不走 `-m`，
/// 免得中文在 ANSI 代码页下变成 `?`。与交付用不同的文件名：两条流程持同一把锁，不会同时写，
/// 分开只是让残留的文件一眼看得出是谁留下的。
const MESSAGE_FILE: &str = ".git/mygitclient-group-commit-msg.txt";

const OPID_PROP: &str = "mygitclient:opid";

/// 用户在确认框里看到并同意的预览事实。锁内重算的结果与它逐项比，不一致就停下让用户重新确认。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCommitExpect {
    pub commits: Vec<String>,
    pub head: String,
    pub baseline_oid: String,
    pub target_tree: String,
    /// F 的路径，与预览的 `files` 同序。
    pub files: Vec<String>,
    pub message: String,
    /// 用户勾「我确认没有依赖」时看到的高置信警告（[`NameDependency::key`]：`名字 + \0 + used_in`）。
    /// 没有警告时为空；PR1 的前端不传，按空算。
    #[serde(default)]
    pub acknowledged: Vec<String>,
}

/// 写回时没写回去的文件。完整内容在分支 HEAD 里（`head_blob`），前端据此给「对比」。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotRestored {
    pub path: String,
    pub head_blob: String,
    pub reason: String,
    /// 写回失败（被占用、只读），磁盘上还是只含这一组的版本。有这样的文件时 journal 留着，
    /// 横幅上「恢复」会再写一次（独立 review 第 3 条：原来照样删 journal，磁盘就停在 T 上）。
    pub retry: bool,
}

/// 一次按组提交（或恢复）的结局。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GroupCommitOutcome {
    /// 提交了。磁盘已写回（`not_restored` 之外），按组提交记录已写，journal 已删。
    Committed {
        rev: u64,
        files: Vec<String>,
        not_restored: Vec<NotRestored>,
    },
    /// 服务器上确定没有这次提交（被拒，或恢复时查证没有）。登记已撤、磁盘已写回、journal 已删。
    Rejected {
        message: String,
        not_restored: Vec<NotRestored>,
    },
    /// 拿不准提交了没有。磁盘已写回，journal 留着（`commitUnknown`），横幅上「恢复」会再查。
    Unknown {
        message: String,
        not_restored: Vec<NotRestored>,
    },
    /// 恢复时工作副本还锁着：上一次的 `svn commit` 可能还在后台跑。磁盘一个字节都没动，journal 留着。
    /// `rev`：服务器上已经查到了这次提交（journal 里记下了，下次「恢复」不再查）。
    /// `not_restored` 恒为空，只为与别的结局同形（前端统一看它决定要不要跟进）。
    Waiting {
        rev: Option<u64>,
        not_restored: Vec<NotRestored>,
    },
}

/// **测试缝**：在流程的几个固定点插一段动作（外部修改、模拟崩溃）。每个点都在对应 phase 落盘之后。
pub trait GroupProbe {
    fn at(&self, _step: GroupStep, _repo: &str) {}
}

impl<F: Fn(GroupStep, &str)> GroupProbe for F {
    fn at(&self, step: GroupStep, repo: &str) {
        self(step, repo)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupStep {
    /// journal 已落盘、新增文件已登记，G2 写 T 之前（`group-writing`）。
    Journaled,
    /// G2 完成：F 已是 T（`group-writing`）。
    Written,
    /// `group-committing` 已落盘，`svn commit` 之前。
    Committing,
    /// `svn commit` 已返回，`group-restoring` 已落盘，G4 之前。
    Committed,
}

/// 一次完整的按组提交。
pub fn run_group_commit(repo: &str, expect: &GroupCommitExpect) -> Result<GroupCommitOutcome> {
    run_group_commit_probed(repo, expect, &|_: GroupStep, _: &str| {})
}

/// [`run_group_commit`] 加测试缝。**只给集成测试用**。
pub fn run_group_commit_probed(
    repo: &str,
    expect: &GroupCommitExpect,
    probe: &dyn GroupProbe,
) -> Result<GroupCommitOutcome> {
    let message = expect.message.trim().to_string();
    if message.is_empty() {
        return Err(GitError::new(
            "svn_group_empty_message",
            "提交信息不能为空。",
        ));
    }
    let opid = new_opid();
    let _lock = svn_lock::acquire(repo, &opid)?;
    if svn_journal::read(repo)?.is_some() {
        return Err(unfinished());
    }

    // G0：锁内重算预检（含 `svn status -u`），与确认框看到的逐项比。这之前什么都没动
    let p = preview_inner(repo, &expect.commits)?;
    verify_expect(&p, expect)?;
    let raw = save_raw(repo, &p.files)?;
    let (log_path, log_rev) = log_anchor(repo, &p.files)?;
    let cfg = read_config(repo)?;
    let has_adds = p.files.iter().any(|f| f.status == "A");
    let targets = if has_adds {
        svn_targets(repo, &cfg.whitelist)?
    } else {
        Vec::new()
    };
    let before = if has_adds {
        snapshot(repo, &targets)?
    } else {
        Vec::new()
    };
    let order: Vec<String> = group_candidates(repo)?
        .into_iter()
        .map(|c| c.oid)
        .filter(|o| expect.commits.contains(o))
        .collect();

    // G1：任何改动之前 journal 落盘（`svn_journal` 模块头「写前」）
    let mut j = Journal {
        opid: opid.clone(),
        flow: Flow::GroupCommit,
        phase: Phase::GroupWriting,
        started_at: now_secs(),
        orig_branch: Some(p.branch.clone()),
        orig_head: Some(p.head.clone()),
        baseline_oid_before: Some(p.baseline_oid.clone()),
        commit_message: Some(message.clone()),
        svn_status_before: before,
        group: Some(GroupJournal {
            commits: order,
            files: p
                .files
                .iter()
                .map(|f| GroupJournalFile {
                    path: f.path.clone(),
                    status: f.status.clone(),
                    head_blob: f.head_blob.clone(),
                    target_blob: f.target_blob.clone(),
                    raw_blob: raw.get(&f.path).cloned().unwrap_or_default(),
                })
                .collect(),
            log_path,
            log_rev,
            commit_unknown: false,
        }),
        ..Default::default()
    };
    // 写回只靠 raw blob。检出过滤器改字节时它与 HEAD 的 blob 不是同一个对象，没有 ref 指着，
    // gc 会清掉。journal 在一天，钉一天
    pin_raw(repo, &opid, raw.values())?;
    if let Err(e) = svn_journal::write(repo, &j) {
        unpin_raw(repo, &opid);
        return Err(e);
    }
    // 写 T 之后 IDE 刷新可能摘掉 changelist（`ignore-on-commit` 也在其中）：先记下，收尾后补挂
    svn_changelist::record(repo, &cfg.whitelist, &opid);

    // 新增文件登记进 SVN（父目录一起），撤销沿用交付的快照比对
    let changes: Vec<DeliverChange> = p
        .files
        .iter()
        .map(|f| DeliverChange {
            status: f.status.clone(),
            path: f.path.clone(),
        })
        .collect();
    if has_adds {
        let adds: Vec<DeliverChange> = changes
            .iter()
            .filter(|c| c.status == "A")
            .cloned()
            .collect();
        match stage(repo, &targets, &adds, &j.svn_status_before) {
            Ok(rec) => {
                j.svn_delta = rec.delta;
                j.new_parent_dirs = rec.new_parent_dirs;
                svn_journal::write(repo, &j)?;
            }
            Err(e) => return abandon(repo, &j, e),
        }
    }

    probe.at(GroupStep::Journaled, repo);

    // G2
    if let Err(e) = write_targets(repo, group(&j)?) {
        return abandon(repo, &j, e);
    }
    probe.at(GroupStep::Written, repo);

    // G3
    let commit_targets = match commit_targets(&j.new_parent_dirs, &changes) {
        Ok(t) => t,
        Err(e) => return abandon(repo, &j, e),
    };
    let msg_file = Path::new(repo).join(MESSAGE_FILE);
    if let Err(e) = std::fs::write(&msg_file, message.as_bytes()) {
        return abandon(repo, &j, e.into());
    }
    j.phase = Phase::GroupCommitting;
    svn_journal::write(repo, &j)?;
    probe.at(GroupStep::Committing, repo);
    let opid_prop = format!("{OPID_PROP}={opid}");
    let mut args: Vec<&str> = vec![
        "commit",
        "--non-interactive",
        "--depth=empty",
        // 同交付：用户 `svn add --force .` 把 `.git` 登记进去时，svn 拒绝受控文件当 -F
        "--force-log",
        "--with-revprop",
        &opid_prop,
        "-F",
        MESSAGE_FILE,
        "--encoding",
        "UTF-8",
        "--",
    ];
    args.extend(commit_targets.iter().map(String::as_str));
    let ran = run_svn_code(repo, &args);
    let _ = std::fs::remove_file(&msg_file);
    let out = match ran {
        Ok(o) => o,
        // svn 根本没起来：什么都没发出去
        Err(e) => {
            j.phase = Phase::GroupWriting;
            svn_journal::write(repo, &j)?;
            return abandon(repo, &j, e);
        }
    };
    // 非零退出但 stdout 里已有「Committed revision N」（例如提交后的工作副本收尾失败）：
    // 服务器上已经有了，直接按已提交收尾，不必绕一圈「拿不准」（独立 review 第 9 条）
    let rev = parse_committed_rev(&out.stdout);
    match rev {
        Some(rev) => {
            j.committed_rev = Some(rev);
            j.phase = Phase::GroupRestoring;
            svn_journal::write(repo, &j)?;
            probe.at(GroupStep::Committed, repo);
            finish_committed(repo, &j, rev)
        }
        None if out.code != 0
            && classify_commit_failure(&out.stderr, &out.stdout) == CommitFailure::Rejected =>
        {
            // 先退回 group-writing 再撤：撤到一半崩了，重开时走撤销而不是查证
            j.phase = Phase::GroupWriting;
            svn_journal::write(repo, &j)?;
            probe.at(GroupStep::Committed, repo);
            let not_restored = not_committed(repo, &j)?;
            Ok(GroupCommitOutcome::Rejected {
                message: rejected_text(&out.stderr),
                not_restored,
            })
        }
        // 非零退出且拿不准；或者退出 0 却读不出 revision（不该发生，同样不能当成没提交）
        None => {
            set_unknown(&mut j);
            svn_journal::write(repo, &j)?;
            probe.at(GroupStep::Committed, repo);
            let not_restored = restore_disk(repo, group(&j)?);
            Ok(GroupCommitOutcome::Unknown {
                message: unknown_text(&j, &out.stderr),
                not_restored,
            })
        }
    }
}

/// 恢复一次中断的按组提交（设计 §4.4）：横幅上的「恢复」，以及结果拿不准之后的再查证。
pub fn resume_group_commit(repo: &str) -> Result<GroupCommitOutcome> {
    let _lock = svn_lock::acquire(repo, &new_opid())?;
    let Some(mut j) = svn_journal::read(repo)? else {
        return Err(GitError::new(
            "svn_group_nothing_to_resume",
            "没有需要恢复的按组提交。",
        ));
    };
    if j.flow != Flow::GroupCommit {
        return Err(GitError::new(
            "svn_group_wrong_flow",
            "这条记录不是按组提交留下的，请用横幅上对应的按钮处理。",
        ));
    }
    match j.phase {
        // 还没发出 svn commit：服务器确定没变
        Phase::GroupWriting => {
            let not_restored = not_committed(repo, &j)?;
            Ok(GroupCommitOutcome::Rejected {
                message: "上一次按组提交在发出 svn commit 之前中断了，服务器上什么都没有发生。\
                          磁盘已写回提交前的内容。"
                    .into(),
                not_restored,
            })
        }
        Phase::GroupCommitting | Phase::GroupRestoring => {
            let found = match j.committed_rev {
                Some(rev) => Found::Yes(rev),
                None => find_commit(repo, group(&j)?, &j.opid),
            };
            // 任何一条路都要写磁盘，写之前先看工作副本还锁不锁着：程序崩溃时 svn commit 不会跟着退出，
            // 还在发文件时写回，别的组的改动可能被一起交上去；已经提交了的，svn 收尾时还可能把文件
            // 重新换成提交的版本。原来只有「查不到」这一条看了（独立 review 第二轮第 1 条）
            if wc_still_locked(repo) {
                let rev = match found {
                    Found::Yes(rev) => Some(rev),
                    _ => None,
                };
                match rev {
                    Some(rev) => {
                        j.committed_rev = Some(rev);
                        j.phase = Phase::GroupRestoring;
                        group_mut(&mut j)?.commit_unknown = false;
                    }
                    None => set_unknown(&mut j),
                }
                svn_journal::write(repo, &j)?;
                return Ok(GroupCommitOutcome::Waiting {
                    rev,
                    not_restored: Vec::new(),
                });
            }
            match found {
                Found::Yes(rev) => {
                    if j.committed_rev != Some(rev) {
                        j.committed_rev = Some(rev);
                        j.phase = Phase::GroupRestoring;
                        group_mut(&mut j)?.commit_unknown = false;
                        svn_journal::write(repo, &j)?;
                    }
                    finish_committed(repo, &j, rev)
                }
                Found::No => {
                    j.phase = Phase::GroupWriting;
                    svn_journal::write(repo, &j)?;
                    let not_restored = not_committed(repo, &j)?;
                    Ok(GroupCommitOutcome::Rejected {
                        message: "查过服务器，上一次按组提交没有发生。登记已撤销，磁盘已写回提交前的内容。"
                            .into(),
                        not_restored,
                    })
                }
                Found::CannotTell(why) => {
                    set_unknown(&mut j);
                    svn_journal::write(repo, &j)?;
                    let not_restored = restore_disk(repo, group(&j)?);
                    Ok(GroupCommitOutcome::Unknown {
                        message: format!(
                            "还是查不出上一次按组提交有没有到服务器：{why}\n磁盘已写回提交前的内容，\
                             记录已保留。网络恢复后再点「恢复」。"
                        ),
                        not_restored,
                    })
                }
            }
        }
        other => Err(GitError::new(
            "svn_group_unknown_phase",
            format!("按组提交的记录停在 {other:?}，这个版本认不出它。什么都不动，记录已保留。"),
        )),
    }
}

fn group(j: &Journal) -> Result<&GroupJournal> {
    j.group.as_ref().ok_or_else(corrupt)
}

fn group_mut(j: &mut Journal) -> Result<&mut GroupJournal> {
    j.group.as_mut().ok_or_else(corrupt)
}

fn corrupt() -> GitError {
    GitError::new(
        "svn_journal_corrupt",
        "按组提交的记录缺少文件清单，没法恢复。什么都不动，记录已保留。",
    )
}

fn set_unknown(j: &mut Journal) {
    j.phase = Phase::GroupRestoring;
    if let Some(g) = j.group.as_mut() {
        g.commit_unknown = true;
    }
}

fn verify_expect(p: &GroupCommitPreview, e: &GroupCommitExpect) -> Result<()> {
    if p.head != e.head || p.baseline_oid != e.baseline_oid {
        return Err(GitError::new(
            "svn_group_state_changed",
            "确认之后分支或基线变了（比如在 IDE 里又提交了一次、或者跟进跑过了）。\
             什么都没有改动，请重新打开按组提交。",
        ));
    }
    let files: Vec<&str> = p.files.iter().map(|f| f.path.as_str()).collect();
    let expected: Vec<&str> = e.files.iter().map(String::as_str).collect();
    if p.target_tree.as_deref() != Some(e.target_tree.as_str()) || files != expected {
        return Err(GitError::new(
            "svn_group_needs_reconfirm",
            "要提交的内容和你确认时看到的不一样了。什么都没有改动，请重新确认一次。",
        ));
    }
    if !p.blockers.is_empty() {
        return Err(GitError::new(
            "svn_group_blocked",
            "确认之后情况变了，现在有拦住提交的原因（例如服务器上有了更新、文件被改动）。\
             什么都没有改动，请重新打开按组提交看原因。",
        ));
    }
    // 锁内重算出的每条高置信警告都要是用户确认过的。不信前端传来的「已勾选」：L2 只取决于三棵树与白名单，
    // 前面已经钉住了 head、基线与 T，正常情况下重算结果与预览相同；真不同时拒绝是安全的方向
    let unconfirmed: Vec<&NameDependency> = p
        .warnings
        .iter()
        .filter(|w| !e.acknowledged.contains(&w.key()))
        .collect();
    if !unconfirmed.is_empty() {
        return Err(GitError::new(
            "svn_group_needs_reconfirm",
            format!(
                "这一组可能依赖别的组，还没有确认：{}。什么都没有改动，请重新确认一次。",
                unconfirmed
                    .iter()
                    .map(|w| format!("{}（{}）", w.qualified, w.used_in))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        ));
    }
    Ok(())
}

/// 存下 F 此刻磁盘上的原始字节（写回用），同时确认「HEAD 按检出的过滤器还原」与磁盘字节完全相同。
///
/// 后一条是写 T 的前提：T 也是按检出的过滤器写到磁盘的。换行规则是 `* -text`，换行本身不会造成
/// 差异；会的是用户仓库里别的过滤器：`ident` 把 `$Id$` 展开、LFS 把指针换成内容、
/// `working-tree-encoding` 转编码。这时照样写 T 交上去，SVN 里收到的是展开 / 转换过的字节。
fn save_raw(repo: &str, files: &[GroupFile]) -> Result<BTreeMap<String, String>> {
    let mut raw = BTreeMap::new();
    let mut mismatch = Vec::new();
    for f in files {
        let bytes = std::fs::read(Path::new(repo).join(&f.path)).map_err(|e| {
            GitError::new(
                "svn_group_read_failed",
                format!("读不了 {}（{e}）。什么都没有改动。", f.path),
            )
        })?;
        if filtered_bytes(repo, &f.path, &f.head_blob)? != bytes {
            mismatch.push(f.path.clone());
            continue;
        }
        let oid = run_git_stdin(
            repo,
            &["hash-object", "-w", "--no-filters", "--stdin"],
            &bytes,
        )?;
        raw.insert(f.path.clone(), oid.trim().to_string());
    }
    if !mismatch.is_empty() {
        return Err(GitError::new(
            "svn_group_checkout_mismatch",
            format!(
                "这些文件在磁盘上的字节和 git 检出它的样子不一样（仓库里配了 ident、LFS、编码转换之类的\
                 过滤器）：\n{}\n按组提交写进去的会是过滤器转换过的内容，交上去就不是你磁盘上的形态了，\
                 所以这里停下，什么都没有改动。请用 TortoiseSVN 提交。",
                list_paths(&mismatch)
            ),
        ));
    }
    Ok(raw)
}

/// 查证「提交发生了没有」时去问 `svn log` 的路径与它此刻的 revision（[`GroupJournal::log_path`]）。
fn log_anchor(repo: &str, files: &[GroupFile]) -> Result<(String, u64)> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(m) = files.iter().find(|f| f.status == "M") {
        candidates.push(m.path.clone());
    } else if let Some(a) = files.first() {
        // 只有新增文件：它自己还不受控，往上找最近的受控目录
        let mut dir = a.path.as_str();
        while let Some((parent, _)) = dir.rsplit_once('/') {
            candidates.push(parent.to_string());
            dir = parent;
        }
    }
    candidates.push(".".into());
    for c in &candidates {
        let out = run_svn_code(repo, &["info", "--xml", "--", &peg_safe(c)])?;
        if out.code != 0 {
            continue;
        }
        let schedules = parse_info_schedules(&out.stdout)?;
        if schedules
            .iter()
            .any(|(_, s)| s.as_deref().is_some_and(|s| s != "normal"))
        {
            continue; // 用户自己 `svn add` 过、还没提交的目录：没有历史可查
        }
        if let Some(e) = parse_info(&out.stdout)?.into_iter().next() {
            if let Ok(rev) = u64::try_from(e.revision) {
                return Ok((c.clone(), rev));
            }
        }
    }
    Err(GitError::new(
        "svn_group_failed",
        "找不到能查提交记录的受控路径（svn info 都失败了）。什么都没有改动。",
    ))
}

enum Found {
    Yes(u64),
    No,
    CannotTell(String),
}

/// 服务器上有没有带着本次 opid 的 revision（`svn log -r HEAD:<提交前的 revision>`）。
///
/// 先问 `log_path`；它在服务器上已经被删或移走时 svn 报 E160013，每次都查不出来，记录就永远
/// 卡着更新、交付、跟进（独立 review 第 5 条）。这时改问工作副本根：范围相同，提交改到的路径
/// 都在它下面。
fn find_commit(repo: &str, g: &GroupJournal, opid: &str) -> Found {
    match log_opid(repo, &g.log_path, g.log_rev, opid) {
        Found::CannotTell(why) if g.log_path != "." => match log_opid(repo, ".", g.log_rev, opid) {
            Found::CannotTell(_) => Found::CannotTell(why),
            found => found,
        },
        found => found,
    }
}

fn log_opid(repo: &str, path: &str, rev: u64, opid: &str) -> Found {
    let range = format!("HEAD:{rev}");
    let out = match run_svn_code(
        repo,
        &[
            "log",
            "--xml",
            "--non-interactive",
            "--with-revprop",
            OPID_PROP,
            "-r",
            &range,
            "--",
            &peg_safe(path),
        ],
    ) {
        Ok(o) => o,
        Err(e) => return Found::CannotTell(e.message),
    };
    if out.code != 0 {
        return Found::CannotTell(out.stderr.trim().to_string());
    }
    match parse_revprop_revs(&out.stdout, OPID_PROP, opid) {
        Ok(revs) => revs.last().map_or(Found::No, |r| Found::Yes(*r)),
        Err(e) => Found::CannotTell(e.message),
    }
}

/// G2：把 F 写成 T。写完逐个核对；有一个不对就整体报错，由调用方写回。
fn write_targets(repo: &str, g: &GroupJournal) -> Result<()> {
    // 写之前逐个再核对磁盘 == G0 存下的原始字节：G0 之后还有 svn status、journal、svn add，
    // 这几秒里 agent / IDE 存了文件，覆盖成 T 之后 G4 会写回旧字节，改动无声丢失（独立 review
    // 第 4 条）。只有 S 改过的文件也查：不写它，但 svn commit 会把被改过的内容交上去
    let changed: Vec<String> = g
        .files
        .iter()
        .filter(|f| disk_raw_hash(repo, &f.path).as_deref() != Some(f.raw_blob.as_str()))
        .map(|f| f.path.clone())
        .collect();
    if !changed.is_empty() {
        return Err(GitError::new(
            "svn_group_changed_on_disk",
            format!(
                "确认之后这些文件又被改过（agent、IDE 或热重载）：\n{}\n\
                 这里停下，没有写任何文件，服务器上什么都没有发生。请先提交这些改动，再按组提交。",
                list_paths(&changed)
            ),
        ));
    }
    for f in &g.files {
        if f.target_blob == f.head_blob {
            continue; // 这个文件只有 S 改过，磁盘本来就是 T
        }
        let bytes = filtered_bytes(repo, &f.path, &f.target_blob)?;
        replace_file(repo, &f.path, &bytes).map_err(|e| {
            GitError::new(
                "svn_group_write_failed",
                format!(
                    "写不进 {}（{}）。可能被别的程序占用着；已经写了的文件会写回原样，服务器上什么都没有发生。",
                    f.path, e.message
                ),
            )
        })?;
    }
    let paths: Vec<String> = g.files.iter().map(|f| f.path.clone()).collect();
    let wrong: Vec<String> = g
        .files
        .iter()
        .zip(disk_hashes(repo, &paths))
        .filter(|(f, d)| d.as_deref() != Some(f.target_blob.as_str()))
        .map(|(f, _)| f.path.clone())
        .collect();
    if !wrong.is_empty() {
        return Err(GitError::new(
            "svn_group_write_failed",
            format!(
                "写完之后这些文件的内容不是要提交的版本（可能被别的程序同时改了）：\n{}\n\
                 这里停下，已经写了的文件会写回原样，服务器上什么都没有发生。",
                list_paths(&wrong)
            ),
        ));
    }
    Ok(())
}

/// 磁盘上的原始字节（不过过滤器）的 blob id；读不了时 `None`。与 [`save_raw`] 同一口径。
fn disk_raw_hash(repo: &str, rel: &str) -> Option<String> {
    let bytes = std::fs::read(Path::new(repo).join(rel)).ok()?;
    run_git_stdin(repo, &["hash-object", "--no-filters", "--stdin"], &bytes)
        .ok()
        .map(|o| o.trim().to_string())
}

/// 工作副本根或白名单里的工作副本上有没释放的写锁。拿不准（命令失败）按「锁着」算：
/// 这里放行的代价是可能把别的组的改动交上去。
fn wc_still_locked(repo: &str) -> bool {
    let Ok(cfg) = read_config(repo) else {
        return true;
    };
    let Ok(wcs) = enumerate_wcs(repo, &cfg.whitelist) else {
        return true;
    };
    // 只认写锁。`Incomplete`（上次 update 没跑完）与这次提交无关，算进来会卡死：
    // 补跑 update 要先收掉这条记录
    matches!(
        find_operation_in_progress(repo, &wcs),
        Ok(Some(InProgress::Locked(_))) | Err(_)
    )
}

/// G4 / 恢复：磁盘 == T 的写回原始字节；== HEAD 的不动；其余不动并列出。可以重复执行。
fn restore_disk(repo: &str, g: &GroupJournal) -> Vec<NotRestored> {
    let paths: Vec<String> = g.files.iter().map(|f| f.path.clone()).collect();
    let disk = disk_hashes(repo, &paths);
    let mut not_restored = Vec::new();
    for (f, d) in g.files.iter().zip(disk) {
        let miss = |reason: &str| NotRestored {
            path: f.path.clone(),
            head_blob: f.head_blob.clone(),
            reason: reason.to_string(),
            retry: false,
        };
        match d.as_deref() {
            Some(d) if d == f.head_blob => {}
            Some(d) if d == f.target_blob => {
                let written = run_git_bytes(repo, &["cat-file", "blob", &f.raw_blob])
                    .and_then(|bytes| replace_file(repo, &f.path, &bytes));
                match written {
                    Ok(()) => {
                        let again = disk_hashes(repo, std::slice::from_ref(&f.path));
                        if again.first().and_then(|o| o.as_deref()) != Some(f.head_blob.as_str()) {
                            not_restored.push(miss("写回之后内容不对，可能被别的程序同时改了。"));
                        }
                    }
                    Err(e) => not_restored.push(NotRestored {
                        retry: true,
                        ..miss(&format!(
                            "写不回去（{}）。磁盘上现在是只含这一组改动的版本；关掉占用它的程序后点横幅上的「恢复」再写。",
                            e.message
                        ))
                    }),
                }
            }
            Some(_) => not_restored.push(miss(
                "提交期间这个文件被改过，没有覆盖。完整内容在分支 HEAD 里，可以对比后自己取回。",
            )),
            None => not_restored.push(miss("读不了磁盘上的这个文件（被占用或不在了）。")),
        }
    }
    not_restored
}

/// 临时文件 + 同目录改名：崩在中间不会留下半个文件。保留原文件的权限位（可执行位、只读）。
fn replace_file(repo: &str, rel: &str, bytes: &[u8]) -> Result<()> {
    let path = Path::new(repo).join(rel);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.mygitclient-{}.tmp", std::process::id()));
    let perms = std::fs::metadata(&path).ok().map(|m| m.permissions());
    let r = (|| -> std::io::Result<()> {
        std::fs::write(&tmp, bytes)?;
        if let Some(p) = &perms {
            std::fs::set_permissions(&tmp, p.clone())?;
            // Windows 上改名覆盖只读文件会 ACCESS_DENIED。svn:needs-lock 的文件提交后 svn 会把它
            // 重新设成只读，写回就一直失败（独立 review 第 3 条）。先去掉目标的只读位，
            // 新文件（tmp）带着原来的只读位换上去。Unix 上改名看目录权限，不需要
            #[cfg(windows)]
            if p.readonly() {
                let mut w = p.clone();
                // 只清 Windows 的只读属性，不是 Unix 上那种「所有人可写」，lint 的担心不适用
                #[allow(clippy::permissions_set_readonly_false)]
                w.set_readonly(false);
                std::fs::set_permissions(&path, w)?;
            }
        }
        std::fs::rename(&tmp, &path)
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// 提交确定没有发生：撤销新增文件的登记、写回磁盘、删 journal。撤销失败时 journal 留着，返回错误。
fn not_committed(repo: &str, j: &Journal) -> Result<Vec<NotRestored>> {
    let g = group(j)?;
    let not_restored = restore_disk(repo, g);
    if g.files.iter().any(|f| f.status == "A") {
        let cfg = read_config(repo)?;
        let targets = svn_targets(repo, &cfg.whitelist)?;
        unstage(repo, &targets, &j.svn_status_before)?;
    }
    if !needs_retry(&not_restored) {
        remove_journal(repo, &j.opid)?;
    }
    Ok(not_restored)
}

/// 钉住写回要用的原始字节的 ref。
fn raw_pin_ref(opid: &str) -> String {
    format!("refs/mygitclient/group/{opid}")
}

/// 钉的 commit 的身份：写死，用户没配 `user.name` 时也不多一个失败点（同 `svn_follow_index`）。
const PIN_IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "mygitclient"),
    ("GIT_AUTHOR_EMAIL", "mygitclient@localhost"),
    ("GIT_COMMITTER_NAME", "mygitclient"),
    ("GIT_COMMITTER_EMAIL", "mygitclient@localhost"),
];

/// 把 `raw` 这几个 blob 包进树、挂到 `refs/mygitclient/group/<opid>`（独立 review 第二轮第 3 条）。
///
/// 多数时候 raw blob 就是 HEAD 的 blob（换行规则 `* -text`，检出不改字节），分支上本来可达；
/// 某些路径另配了改字节的检出过滤器（`eol=crlf` 等）时，`hash-object -w` 写出的是一个没有 ref 指着的
/// 散对象，journal 只是一个文件，gc 看不见它。记录留得久（断网几天、文件一直被占着），或者用户跑了
/// `gc --prune=now`，写回就永远读不到原始字节。包成 commit 再挂 ref，与跟进钉索引的做法一致
/// （`svn_follow_index::pin_raw_index`）。
fn pin_raw<'a>(repo: &str, opid: &str, raw: impl Iterator<Item = &'a String>) -> Result<()> {
    let blobs: BTreeSet<&String> = raw.collect();
    let listing: String = blobs
        .iter()
        .map(|b| format!("100644 blob {b}\t{b}\n"))
        .collect();
    let tree = run_git_stdin(repo, &["mktree"], listing.as_bytes())?;
    let msg = format!("mygitclient: group commit {opid} raw bytes");
    let commit = run_git_env(
        repo,
        &["commit-tree", tree.trim(), "-m", &msg],
        &PIN_IDENTITY,
    )?;
    run_git(repo, &["update-ref", &raw_pin_ref(opid), commit.trim()])?;
    Ok(())
}

/// 拆掉 [`pin_raw`] 的 ref。删不掉只是多留一个 ref（不影响任何流程），记一笔，不报错。
fn unpin_raw(repo: &str, opid: &str) {
    let r = raw_pin_ref(opid);
    match run_git_code(repo, &["rev-parse", "-q", "--verify", &r]) {
        Ok((0, _)) => {
            if let Err(e) = run_git(repo, &["update-ref", "-d", &r]) {
                log::warn!("按组提交：拆不掉 {r}：{}", e.message);
            }
        }
        Ok(_) => {}
        Err(e) => log::warn!("按组提交：查不了 {r}：{}", e.message),
    }
}

/// 删 journal，再拆钉住原始字节的 ref。顺序不能反：journal 还在时 ref 没了，写回就没有依据。
fn remove_journal(repo: &str, opid: &str) -> Result<()> {
    svn_journal::remove(repo)?;
    unpin_raw(repo, opid);
    Ok(())
}

/// 有写回失败的文件：journal 留着（phase 不变），「恢复」重走写回。
fn needs_retry(not_restored: &[NotRestored]) -> bool {
    not_restored.iter().any(|n| n.retry)
}

/// 提交之前就失败了：收拾干净后把原因原样交出去。收拾本身失败时 journal 留着，两个原因一起报。
fn abandon(repo: &str, j: &Journal, cause: GitError) -> Result<GroupCommitOutcome> {
    match not_committed(repo, j) {
        Ok(not_restored) if not_restored.is_empty() => Err(cause),
        Ok(not_restored) => Err(GitError::new(
            &cause.code,
            format!(
                "{}\n另外这些文件没能写回：\n{}{}",
                cause.message,
                list_paths(
                    &not_restored
                        .iter()
                        .map(|n| n.path.clone())
                        .collect::<Vec<_>>()
                ),
                if needs_retry(&not_restored) {
                    "\n记录已保留：关掉占用它们的程序后，点横幅上的「恢复」再写。"
                } else {
                    ""
                }
            ),
        )),
        Err(e) => Err(GitError::new(
            &cause.code,
            format!(
                "{}\n收拾的时候又出了错：{}\n记录已保留，请用横幅上的「恢复」再试。",
                cause.message, e.message
            ),
        )),
    }
}

/// 提交确定发生了：写回磁盘、写按组提交记录、删 journal。可以重复执行。
fn finish_committed(repo: &str, j: &Journal, rev: u64) -> Result<GroupCommitOutcome> {
    let g = group(j)?;
    let not_restored = restore_disk(repo, g);
    write_record(
        repo,
        &GroupRecord {
            version: RECORD_VERSION,
            opid: j.opid.clone(),
            rev,
            at_ms: record_now_ms(),
            head: j.orig_head.clone().unwrap_or_default(),
            paths: g.files.iter().map(|f| f.path.clone()).collect(),
            commits: g.commits.clone(),
        },
    )?;
    // 记录照写（提交确实发生了，按 opid 覆盖写，重复无害）；写回没完成时 journal 留着，
    // 跟进被它挡住，「恢复」写回之后再走到这里删掉
    if !needs_retry(&not_restored) {
        remove_journal(repo, &j.opid)?;
    }
    Ok(GroupCommitOutcome::Committed {
        rev,
        files: g.files.iter().map(|f| f.path.clone()).collect(),
        not_restored,
    })
}

fn rejected_text(stderr: &str) -> String {
    format!(
        "SVN 拒绝了这次提交，服务器上什么都没有发生，磁盘已写回提交前的内容。svn 原话：\n{}",
        stderr.trim()
    )
}

fn unknown_text(j: &Journal, stderr: &str) -> String {
    format!(
        "提交已经发出，但没有拿到服务器的明确答复：\n{}\n它可能已经成功，也可能没有。\
         磁盘已写回提交前的内容，记录已保留。网络恢复后点横幅上的「恢复」，会去服务器上查带着 \
         {OPID_PROP}={} 的 revision 再收尾。",
        stderr.trim(),
        j.opid
    )
}

fn parse_committed_rev(stdout: &str) -> Option<u64> {
    let rest = &stdout[stdout.find("Committed revision ")? + "Committed revision ".len()..];
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// 按组提交没收尾、且 F 里还有文件停在「只含这一组」的版本（T）上时，拒绝会把磁盘内容写进 git 或
/// 换掉磁盘的操作（暂存、提交、检出、stash、丢弃、revert）。这时提交，等于在分支上把别的组的改动悄悄撤掉
/// （独立 review 第二轮第 4 条）。磁盘已经写回（拿不准、但已写回）时放行：断网几小时也能照常干活。
///
/// 读不出 journal（坏了）时报错；读不了磁盘的文件按「停在 T 上」算，方向是少放行。
pub(crate) fn refuse_while_files_at_target(repo: &str) -> Result<()> {
    let Some(j) = svn_journal::read(repo)? else {
        return Ok(());
    };
    if j.flow != Flow::GroupCommit {
        return Ok(());
    }
    let Some(g) = j.group.as_ref() else {
        return Err(corrupt());
    };
    let split: Vec<&GroupJournalFile> = g
        .files
        .iter()
        .filter(|f| f.target_blob != f.head_blob)
        .collect();
    let paths: Vec<String> = split.iter().map(|f| f.path.clone()).collect();
    let at_target: Vec<String> = split
        .iter()
        .zip(disk_hashes(repo, &paths))
        .filter(|(f, d)| d.as_deref().is_none_or(|d| d == f.target_blob))
        .map(|(f, _)| f.path.clone())
        .collect();
    if at_target.is_empty() {
        return Ok(());
    }
    Err(GitError::new(
        "svn_group_commit_unfinished",
        format!(
            "按组提交还没收尾，这些文件在磁盘上还是只含这一组改动的版本：\n{}\n\
             这时暂存、提交或切换，会把别的组的改动从分支上撤掉。请先点顶部横幅上的「恢复」。",
            list_paths(&at_target)
        ),
    ))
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
