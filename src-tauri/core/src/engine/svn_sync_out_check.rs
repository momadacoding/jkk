//! `sync_out` 的前置检查（spec §8.1 第 0–8 条）与 D1 / D2 清单。**纯读**：不拿锁、
//! 不写 journal、不建 ref、不碰磁盘。确认框里的全部事实都来自这里（计划 B1）。

use crate::engine::git_cli::{run_git, run_git_code};
use crate::engine::svn_basemap::{read_base_map, BaseMap};
use crate::engine::svn_cli::{run_svn, with_scan_cache};
use crate::engine::svn_config::{read_config, SvnConfig, BASELINE_BRANCH};
use crate::engine::svn_deliver::{plan_deliver, LocalOnlyCommit};
use crate::engine::svn_externals::detect_pinned;
use crate::engine::svn_include_check::normalize_roots;
use crate::engine::svn_journal;
use crate::engine::svn_lock;
use crate::engine::svn_preflight::svn_targets;
use crate::engine::svn_scope::WScope;
use crate::engine::svn_sync::{check_sync, SyncVerdict};
use crate::engine::svn_sync_check::{
    check_git_idle, current_branch, list_paths, precheck_include_set, rev_parse, unfinished_error,
};
use crate::engine::svn_tombstone::{read_denied, server_head_rev_with};
use crate::engine::svn_util::short;
use crate::engine::svn_wc::peg_safe;
use crate::engine::svn_wc::units_cached;
use crate::engine::svn_xml::{ancestor_dirs, parse_update_status};
use crate::error::{GitError, Result};
use crate::vcs::{detect_repo_kind, RepoKind};

/// D1 清单里的一条。`status` 只会是 `A` / `M` / `D`（`--no-renames`，其余状态拒绝）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverChange {
    pub status: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncOutPreview {
    pub orig_branch: String,
    pub orig_head: String,
    pub baseline_oid: String,
    pub baseline_rev: u64,
    /// 服务器 HEAD revision。执行时这一次查询就是 D3.5（计划 B13）。
    pub remote_rev: u64,
    pub deliver_oid: String,
    pub deliver_tree: String,
    pub changes: Vec<DeliverChange>,
    pub local_only: Vec<LocalOnlyCommit>,
    /// 白名单目录里 git 管不到、有本地修改的文件（§8.1 第 2 条后半）。D6 会走到它们
    /// 头上，所以**非空时必须由用户确认**，确认只授权 update，不授权任何 revert。
    pub outside_changes: Vec<String>,
}

/// 给界面用的入口：锁被拿着、或有未收尾的 journal 时直接拒绝。
pub fn preview_sync_out(repo: &str) -> Result<SyncOutPreview> {
    svn_lock::assert_not_syncing(repo)?;
    // 同 `preview_sync_in`：锁外读 wc.db，期间开始的同步拿锁后等它读完
    let _read = svn_lock::background_read(repo)?;
    if let Some(j) = svn_journal::read(repo)? {
        return Err(crate::engine::svn_journal::unfinished_for(
            &j,
            unfinished_error(),
        ));
    }
    check_sync_out(repo)
}

/// §8.1 第 0–8 条 + D0.5（对象层）+ D1 / D2。**不查锁**：持锁者在锁内复核时调它。
///
/// 顺序：纯本地的先查、便宜的先查，走网络的放最后（§8.1 第 5 条）。
///
/// 整个检查在一个扫描缓存范围里（[`with_scan_cache`]）：失同步判定与第 8 条预检的脏清单
/// 发的是同一条全量 `svn status`（`STATUS_SCAN`），只遍历一遍。范围里不发 SVN 写命令。
pub(crate) fn check_sync_out(repo: &str) -> Result<SyncOutPreview> {
    with_scan_cache(|| check_sync_out_uncached(repo))
}

fn check_sync_out_uncached(repo: &str) -> Result<SyncOutPreview> {
    if detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库。",
        ));
    }
    let cfg = read_config(repo)?;

    check_git_idle(repo, "sync_out_git_busy", "交付")?; // 第 3 条
    let orig_branch = attached_branch(repo)?; // 第 4 条
    let orig_head = rev_parse(repo, "HEAD")?;
    let baseline_oid = rev_parse(repo, &format!("refs/heads/{BASELINE_BRANCH}"))?;
    let base = read_base_map(repo, &baseline_oid)?;
    refuse_mixed_baseline(&base)?;
    require_on_latest_baseline(repo, &baseline_oid, &orig_head, &orig_branch)?; // 第 0 条

    if !detect_pinned(repo, &cfg.whitelist)?.is_empty() {
        return Err(GitError::new(
            "sync_out_pinned_unsupported",
            "白名单所在的 external 被 `-r` 钉住了（pinned 模式）。本版本的「更新」还不支持\
             这种形态，交付之后基线也就跟不上，所以不在这里冒险。请先用 TortoiseSVN 交付。",
        ));
    }

    let status = check_sync(repo)?; // 第 1 条
    if !matches!(status.verdict, SyncVerdict::InSync) {
        return Err(GitError::new(
            "sync_out_out_of_sync",
            format!(
                "基线已经失同步（白名单 revision {:?}，基线记的是 r{}）。在失同步的基线上算出来的\
                 「改了什么」不可信，请先处理顶部的失同步横幅（多半点「更新」即可）。",
                status.node_revs, status.baseline_rev
            ),
        ));
    }

    let dirty = git_dirty(repo, &cfg)?; // 第 2 条前半
    if !dirty.is_empty() {
        return Err(GitError::new(
            "sync_out_dirty",
            format!(
                "白名单里还有没提交的改动：\n{}\n交付的是提交过的内容，这些改动不会被悄悄带上，\
                 也不会被悄悄排除。请先提交（不打算交付的就勾「仅本地，不交付」提交），或者撤销。",
                list_paths(&dirty)
            ),
        ));
    }

    // 第 6、7 条与 D0.5：对象层，不碰磁盘（计划 B2）
    let plan = plan_deliver(repo, &baseline_oid, &orig_head)?;
    let changes = changed_files(repo, &cfg, &baseline_oid, &plan.deliver_oid)?; // D1 / D2
    if changes.is_empty() {
        return Err(nothing_to_deliver(plan.local_only.len()));
    }

    precheck_include_set(
        repo,
        &WScope::for_repo(repo, &cfg)?,
        "交付前的检查没通过：按当前的忽略规则，git 将要收进来的文件与配置声明的不一致。\
         还没开始交付，什么都没有改动。",
        "本应用在这个仓库上绕不开它们，这次请改用 TortoiseSVN 提交。",
    )?; // 第 8 条

    let outside_changes = outside_changes(repo, &cfg)?; // 第 2 条后半

    // 第 5 条：走网络，放最后
    let remote_rev = remote_head_rev(repo)?;
    if remote_rev != status.baseline_rev {
        return Err(GitError::new(
            "sync_out_server_ahead",
            format!(
                "服务器上已经有 r{remote_rev}，你的基线还在 r{}。请先「更新」，再交付——\
                 在旧 revision 上交付，SVN 也会拒绝有冲突的文件。什么都没有改动。",
                status.baseline_rev
            ),
        ));
    }

    Ok(SyncOutPreview {
        orig_branch,
        orig_head,
        baseline_oid,
        baseline_rev: status.baseline_rev,
        remote_rev,
        deliver_oid: plan.deliver_oid,
        deliver_tree: plan.deliver_tree,
        changes,
        local_only: plan.local_only,
        outside_changes,
    })
}

fn attached_branch(repo: &str) -> Result<String> {
    let Some(branch) = current_branch(repo)? else {
        let at = rev_parse(repo, "HEAD").unwrap_or_default();
        return Err(GitError::new(
            "sync_out_detached_head",
            format!(
                "HEAD 没有附着在分支上（停在 {}）。交付之后要把一个分支接到新基线上，\
                 detached HEAD 没有分支可接。请 `git switch -c <新分支名>` 或切回原来的分支。",
                short(&at)
            ),
        ));
    };
    if branch == BASELINE_BRANCH {
        return Err(GitError::new(
            "sync_out_on_baseline",
            format!("当前在基线分支 `{BASELINE_BRANCH}` 上。请切回你的工作分支再交付。"),
        ));
    }
    Ok(branch)
}

/// §8.1 第 0 条：唯一挡得住「拿旧基线的分支交付」的一条（spec §8.1.2）。
fn require_on_latest_baseline(repo: &str, base: &str, head: &str, branch: &str) -> Result<()> {
    let (code, _) = run_git_code(repo, &["merge-base", "--is-ancestor", base, head])?;
    match code {
        0 => Ok(()),
        1 => Err(GitError::new(
            "sync_out_behind_baseline",
            format!(
                "分支 `{branch}` 还停在旧基线上，没有包含最新的 `{BASELINE_BRANCH}`。\
                 强行交付会把别人（或你自己另一个分支）上一次交付的文件当成删除提上去。\
                 请先对这个分支点一次「更新」，再交付。什么都没有改动。"
            ),
        )),
        _ => Err(GitError::new(
            "sync_out_behind_baseline",
            format!(
                "查不出分支 `{branch}` 是否包含最新基线（git 退出 {code}）。查不成不等于没问题，这里停下。"
            ),
        )),
    }
}

/// 白名单内 git 的未提交改动，含未跟踪文件。
///
/// 不含未跟踪的嵌套 git 仓库：`--untracked-files=all` 下只有它们是一条带尾斜杠的目录（`?? X/`）。
/// 它们在 git 里提交不了（只会记成子模块指针），交付也不碰它们；算进来的话，白名单里的一个
/// worktree 就让交付永远过不去（spec 2026-12-11-svn-nested-git-design）。受 SVN 管的嵌套仓库
/// 在 git 里有条目，里面的改动照常按文件列出。
pub(crate) fn git_dirty(repo: &str, cfg: &SvnConfig) -> Result<Vec<String>> {
    let roots = normalize_roots(&cfg.whitelist);
    if roots.is_empty() {
        return Err(GitError::new("svn_empty_whitelist", "白名单是空的。")); // §12.2
    }
    let mut args = vec!["status", "--porcelain", "-z", "--untracked-files=all", "--"];
    args.extend(roots.iter().map(String::as_str));
    let out = run_git(repo, &args)?;
    let mut paths = Vec::new();
    let mut it = out.split('\0').filter(|s| !s.is_empty());
    while let Some(entry) = it.next() {
        let untracked_repo = entry.starts_with("?? ") && entry.ends_with('/');
        if entry.len() > 3 && !untracked_repo {
            paths.push(entry[3..].to_string());
        }
        // `-z` 下改名 / 复制的条目后面紧跟一个原路径字段
        if entry.starts_with('R') || entry.starts_with('C') {
            it.next();
        }
    }
    Ok(paths)
}

/// D1 + D2：`git diff --name-status --no-renames base deliver`，再核对白名单（计划 B9）。
pub(crate) fn changed_files(
    repo: &str,
    cfg: &SvnConfig,
    base: &str,
    deliver: &str,
) -> Result<Vec<DeliverChange>> {
    let out = run_git(
        repo,
        &["diff", "--name-status", "--no-renames", "-z", base, deliver],
    )?;
    let mut it = out.split('\0').filter(|s| !s.is_empty());
    let mut changes = Vec::new();
    let mut odd = Vec::new();
    while let Some(st) = it.next() {
        let Some(path) = it.next() else { break };
        match st {
            "A" | "M" | "D" => changes.push(DeliverChange {
                status: st.to_string(),
                path: path.to_string(),
            }),
            other => odd.push(format!("{other} {path}")),
        }
    }
    if !odd.is_empty() {
        return Err(GitError::new(
            "sync_out_unsupported_change",
            format!(
                "下面这些变化不是普通的新增 / 修改 / 删除（多半是文件和符号链接互换）：\n{}\n\
                 SVN 侧没有对应的操作，请用 TortoiseSVN 处理它们。",
                list_paths(&odd)
            ),
        ));
    }
    // 只改大小写的改名在 D1 里是一对 D + A，而在 Windows（大小写不敏感）的磁盘上是
    // 同一个文件：D4 先 add 新名、再 `svn delete` 旧名，删掉的正是要交付的那个文件
    let case_renames: Vec<String> = changes
        .iter()
        .filter(|d| d.status == "D")
        .filter_map(|d| {
            let lower = d.path.to_lowercase();
            changes
                .iter()
                .find(|a| a.status == "A" && a.path != d.path && a.path.to_lowercase() == lower)
                .map(|a| format!("{} → {}", d.path, a.path))
        })
        .collect();
    if !case_renames.is_empty() {
        return Err(GitError::new(
            "sync_out_unsupported_change",
            format!(
                "下面这些改名只改了大小写：\n{}\nWindows 上新旧两个名字是同一个文件，本应用没法安全地\
                 把它登记成「删旧加新」。请用 TortoiseSVN 的 Rename 单独提交这次改名（先把 git 里的\
                 这次改名撤掉），再交付其余改动。什么都没有改动。",
                list_paths(&case_renames)
            ),
        ));
    }
    let scope = WScope::for_repo(repo, cfg)?;
    let w_files = scope.filter(changes.iter().map(|c| c.path.as_str()))?;
    let not_w: Vec<String> = changes
        .iter()
        .filter(|c| !w_files.contains(&c.path))
        .map(|c| c.path.clone())
        .collect();
    if not_w.is_empty() {
        return Ok(changes);
    }
    // 「尊重」口径下，白名单里、却被后来出现的 `.gitignore` 挡住的新文件也不是 W-file
    // （参照的是基线树，设计 §4）。照样拒绝，但要说清是哪一行挡的——它们不是 `git add -f`
    // 加进来的，「不在白名单里」会把人引到错的方向（/code-review 第 4 条）。
    let hidden = scope.hidden_reasons(not_w.iter().map(String::as_str))?;
    let outside: Vec<String> = not_w
        .into_iter()
        .filter(|p| !hidden.contains_key(p))
        .collect();
    let outside_msg = (!outside.is_empty()).then(|| {
        format!(
            "下面这些改动不在白名单里，本应用不替你交付它们：\n{}\n它们多半是用 `git add -f` \
             加进来的。交付之后分支会接到服务器的新内容上，这些改动会从分支上消失——所以这里\
             停下，不悄悄跳过。请先把它们移出这个分支的提交，或用 TortoiseSVN 提交。",
            list_paths(&outside)
        )
    });
    if hidden.is_empty() {
        return Err(GitError::new(
            "sync_out_outside_whitelist",
            outside_msg.unwrap_or_default(),
        ));
    }
    let lines: Vec<String> = hidden
        .iter()
        .map(|(p, v)| format!("{p}（{}）", v.describe(repo)))
        .collect();
    let mut msg = format!(
        "下面这些改动在白名单里，但被 .gitignore 挡住了，又还不在基线里。这个仓库建库时选了\
         「尊重已有的 .gitignore 规则」，按这个口径它们不交给 git 管，本应用不替你交付：\n{}\n\
         想交付它们，请先删掉或改掉挡住它们的那一行（那个 .gitignore 受 SVN 版本控制的话，这本身\
         也是一次要交付的改动），或用 TortoiseSVN 提交；不想交付，请把它们移出这个分支的提交。",
        list_paths(&lines)
    );
    if let Some(o) = outside_msg {
        msg.push_str("\n\n另外，");
        msg.push_str(&o);
    }
    Err(GitError::new("sync_out_hidden_by_gitignore", msg))
}

/// 白名单目录里 git 管不到、有本地修改的文件（W-path 减 W-file，§6.3.2）。有 svn 冲突态就拒绝。
fn outside_changes(repo: &str, cfg: &SvnConfig) -> Result<Vec<String>> {
    let mut local = Vec::new();
    // 只因为「不见了」才算改动的条目；其中是别的条目祖先的就是被删掉的目录
    let mut only_missing = std::collections::HashSet::new();
    // 所有条目的祖先路径
    let mut parents = std::collections::HashSet::new();
    let mut conflicted = Vec::new();
    let mut entries = Vec::new();
    for t in svn_targets(repo, &cfg.whitelist)? {
        let xml = run_svn(
            repo,
            &[
                "status",
                "--xml",
                "--ignore-externals",
                "--non-interactive",
                "--",
                &peg_safe(&t),
            ],
        )?;
        entries.extend(parse_update_status(&xml)?.entries);
    }
    // 整批判一次：「尊重 .gitignore」时每次判定都是一次 git 子进程
    let w_files = WScope::for_repo(repo, cfg)?.filter(entries.iter().map(|e| e.path.as_str()))?;
    for e in entries {
        parents.extend(ancestor_dirs(&e.path).map(str::to_string));
        if e.is_conflicted() {
            conflicted.push(e.path.clone());
            continue;
        }
        if w_files.contains(&e.path) {
            continue; // git 管着，上面的 git_dirty 已经要求它干净
        }
        if e.is_local_change() {
            if e.is_only_missing() {
                only_missing.insert(e.path.clone());
            }
            local.push(e.path.clone());
        }
    }
    // 被删掉的目录不是「你改过的文件」：`git rm` 删掉目录里最后一个文件时 git 顺手删掉空目录，
    // svn 把目录本身报成 missing，没有扩展名就被当成了被排除的文件（2026-10-13 E2E 场景 1 实测）。
    // 目录里真正被改动的非 W-file 会作为它自己的条目报出来，不会漏。
    // 只跳过这一种：目录的属性改动、replaced 是目录自己的本地改动，照样要确认（2026-10-16 review）
    let mut out: Vec<String> = local
        .into_iter()
        .filter(|p| !(only_missing.contains(p) && parents.contains(p)))
        .collect();
    if !conflicted.is_empty() {
        return Err(GitError::new(
            "sync_out_svn_conflicted",
            format!(
                "这次没有交付，什么都没改动。白名单里有 SVN 冲突还没处理：\n{}\n\
                 交付完要对白名单 svn update，冲突的文件会被跳过、停在旧版本上，所以要先解决。\
                 git 不管的文件（美术、.prefab 等）上的冲突可以在本应用的「SVN 冲突列表」里解决，\
                 其余的请用 TortoiseSVN 解决（Resolve）。",
                list_paths(&conflicted)
            ),
        ));
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// 基线是混合版本时拒绝交付（分析 §6.8 第一期）。
///
/// 放在最前面、只读本地：不能靠后面的 `remoteRev == baselineRev` 碰巧拦住——floor 取最小值时
/// 混合 ⇒ floor < 服务器 HEAD，它确实会拦，但说的是「服务器上有更新的提交、请先更新」，
/// 而用户多半刚用 TortoiseSVN 提交过，那句话会让他以为是同事的改动。交付在混合基线上算出的
/// 清单本身也不可信：没有单一的 revision 可以拿来做 D6 之后的记账。
fn refuse_mixed_baseline(base: &BaseMap) -> Result<()> {
    if base.is_single() {
        return Ok(());
    }
    let mut parts = Vec::new();
    if !base.revs.is_empty() {
        parts.push(format!("{} 个文件在更新的 revision", base.revs.len()));
    }
    if !base.gone.is_empty() {
        parts.push(format!("{} 个文件已在 SVN 上删除", base.gone.len()));
    }
    Err(GitError::new(
        "sync_out_mixed_baseline",
        format!(
            "基线是混合版本：停在 r{}，另有 {}（在 TortoiseSVN 里提交过、或只更新过部分目录）。\
             本版本只能在单一 revision 的基线上交付。\
             请先更新，或继续用 TortoiseSVN 提交后点跟进。什么都没有改动。",
            base.floor,
            parts.join("，")
        ),
    ))
}

/// 服务器 HEAD revision。与墓碑核对共用 [`server_head_rev_with`]，只是错误码与文案是交付侧的。
fn remote_head_rev(repo: &str) -> Result<u64> {
    server_head_rev_with(repo, &units_cached(repo)?, |why, raw| {
        let next = if read_denied(raw) {
            "请联系 SVN 管理员开通读权限后再试一次"
        } else {
            "请确认能连上 SVN 服务器后再试一次"
        };
        GitError::new(
            "sync_out_server_unreachable",
            format!("{why}，什么都没有改动。{next}。svn 原话：{raw}"),
        )
    })
}

fn nothing_to_deliver(local_only: usize) -> GitError {
    let tail = if local_only > 0 {
        format!(
            "这个分支上有 {local_only} 个本地补丁（标了「仅本地，不交付」），它们被排除了——\
             如果其中有本该交付的，去掉那个标记后再来。"
        )
    } else {
        "分支和基线的内容完全一样。".to_string()
    };
    GitError::new(
        "sync_out_nothing_to_deliver",
        format!("没有可交付的改动。{tail}"),
    )
}
