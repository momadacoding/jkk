//! `sync_in` 的前置检查（spec §7.2 第 1–6 条）。**全部是纯读。**
//!
//! 第 7 条（拿锁、锁内复核）属于执行，见 `svn_sync_in::run_sync_in`：它在锁里
//! 再调一次 [`check_sync_in`]，拿结果与预览时给用户看过的比。
//!
//! # 顺序
//!
//! 本地的、便宜的检查在前，走网络的 `svn status -u` 放在最后：断网时用户先看到
//! 的应当是「你在 detached HEAD 上」这种能自己修的问题，而不是一条网络错误。

use crate::engine::git_cli::{run_git, run_git_code};
use crate::engine::svn_baseline::git_dir;
use crate::engine::svn_cli::{run_svn, with_scan_cache};
use crate::engine::svn_config::{read_config, BASELINE_BRANCH};
use crate::engine::svn_conflict::SvnConflict;
use crate::engine::svn_dirty::{classify, explained_paths, read_dirty};
use crate::engine::svn_externals::detect_pinned;
use crate::engine::svn_include_check::dry_run_include_set_titled;
use crate::engine::svn_nested::NestedGit;
use crate::engine::svn_preflight::{
    check_targets, find_operation_in_progress, incomplete_in_scan, InProgress,
};
use crate::engine::svn_scope::WScope;
use crate::engine::svn_sync::{check_sync_with_nodes, SyncVerdict};
use crate::engine::svn_util::short;
use crate::engine::svn_wc::enumerate_wcs;
use crate::engine::svn_xml::{ancestor_dirs, parse_update_status, UpdateStatusEntry};
use crate::engine::{svn_journal, svn_lock};
use crate::error::{GitError, Result};
use crate::vcs::{detect_repo_kind, RepoKind};

/// 预览：给确认框看的全部事实。执行时原样带回来（`SyncInExpect`）做锁内复核。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncInPreview {
    pub orig_branch: String,
    pub orig_head: String,
    pub baseline_oid: String,
    pub baseline_rev: u64,
    /// 这次会更新到的 revision（`svn status -u` 的 `<against>`）。
    pub target_rev: u64,
    /// 计划 A16：SVN 侧有新内容、要先把基线跟上时，跟上之后的 floor。外部**整体** update
    /// 时就是那个 revision；计划 Task 5 起只提交不更新、局部 update 也接管，这时它可能
    /// 等于 `baseline_rev`（floor 没动，有文件在更新的 revision 上）。
    /// `Some` 时执行会先把基线跟上（`rebuild_baseline`），再走 S0–S11；确认框必须说出这件事。
    pub catch_up_rev: Option<u64>,
}

/// 给界面用的入口：锁被拿着、或有未收尾的 journal 时直接拒绝。
pub fn preview_sync_in(repo_root: &str) -> Result<SyncInPreview> {
    svn_lock::assert_not_syncing(repo_root)?;
    // 预览在锁外读 wc.db，期间开始的同步（自动跟进、另一个标签）拿锁后等它读完（第二轮独立
    // review 第 3 条）。随本函数返回注销，之后的执行自己拿锁
    let _read = svn_lock::background_read(repo_root)?;
    if let Some(j) = svn_journal::read(repo_root)? {
        return Err(crate::engine::svn_group_commit::unfinished_for(
            &j,
            unfinished_error(),
        ));
    }
    check_sync_in(repo_root)
}

/// 预览与执行两处都要说这句话，收在一起免得两份文案说出不同的事。
pub(crate) fn unfinished_error() -> GitError {
    GitError::new(
        "sync_in_unfinished",
        "上一次同步还没有收尾。请先在顶部横幅上选择「继续」或「放弃」，\
         再发起新的更新——两次同步的记录不能叠在一起。",
    )
}

/// 第 1–6 条。**不查锁**：持锁者在锁内复核时调它，查锁会把自己挡住。
///
/// 整个检查在一个扫描缓存范围里（[`with_scan_cache`]）：失同步判定、纳入集合预检的脏清单
/// 发的是同一条全量 `svn status`（`STATUS_SCAN`），只遍历一遍。范围里不发 SVN 写命令。
pub(crate) fn check_sync_in(repo_root: &str) -> Result<SyncInPreview> {
    with_scan_cache(|| check_sync_in_uncached(repo_root, None))
}

/// 接管（重建基线）之后的复核：本地的几条照常重跑，服务器那一侧（第 4、5 条：会更新到哪个
/// revision、会碰到哪些 git 不管的本地改动、冲突与撞名）沿用 `asked` 的答案，不再问服务器。
///
/// `asked` 必须是同一次持锁里、重建之前刚做的 [`check_sync_in`]。重建基线只移动 `svn/base`，
/// 不碰工作副本，那次 `svn status -u` 的答案不会因它而变；再问一次只是多一次网络往返
/// （第 75 号 issue，PR 第 49 条第二轮 review 第 9 条）。
///
/// 没再问服务器留下的窗口：重建的这几秒里有人改了一个 git 不管、这次更新又会碰到的文件，
/// 确认框里不会列出它。复核之后到 S5 之间本来就有同样长短的窗口（见下面撞名那段注释），
/// 两者都只有几秒。
pub(crate) fn recheck_sync_in_after_catch_up(
    repo_root: &str,
    asked: &SyncInPreview,
) -> Result<SyncInPreview> {
    with_scan_cache(|| check_sync_in_uncached(repo_root, Some(asked)))
}

fn check_sync_in_uncached(repo_root: &str, asked: Option<&SyncInPreview>) -> Result<SyncInPreview> {
    if detect_repo_kind(repo_root) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库。",
        ));
    }
    let cfg = read_config(repo_root)?;
    let scope = WScope::for_repo(repo_root, &cfg)?;

    check_git_idle(repo_root, "sync_in_git_busy", "更新")?; // 第 1 条
    let orig_branch = attached_branch(repo_root)?; // 第 3 条
    let orig_head = rev_parse(repo_root, "HEAD")?;
    let baseline_oid = rev_parse(repo_root, &format!("refs/heads/{BASELINE_BRANCH}"))?;
    assert_linear(repo_root, &baseline_oid, &orig_head)?; // 第 6 条前半

    if !detect_pinned(repo_root, &cfg.whitelist)?.is_empty() {
        return Err(GitError::new(
            "sync_in_pinned_unsupported",
            "白名单所在的 external 被 `-r` 钉住了（pinned 模式）。这种形态需要改用\
             「项目根 --ignore-externals + 逐个 external 显式 update」的两步更新，\
             本版本还没有实现，所以不在这里冒险。请先用 TortoiseSVN 更新，\
             再用「重建基线」把基线跟上。",
        ));
    }

    // 工作副本上有没跑完的 svn 操作（2026-11-27 事故报告第 ⑤⑨ 条）。与重建基线的 P3 同一套判定：
    // 各工作副本根（`find_operation_in_progress`），加上白名单全量扫描里的 incomplete
    // （`incomplete_in_scan`：只对子目录跑的 update 被打断时，根是干净的）。原来这里不查，确认之后
    // 才在重建基线时被拦下，提示也不说对哪个目录做什么。
    //
    // - 写锁：svn update 一定跑不动，一律拦。
    // - incomplete：要先把基线跟上时才拦（录不了残缺的树），判定不是能接管的那两种时也用这句话说
    //   （独立 review：原来落进「基线已经失同步」）。不用跟上时放行，接下来的 svn update 正好把它补齐
    //   （`precheck_include_set` 的「`incomplete` 的目录」一节）。
    //
    // 放在判定之前，判定本身的 `WcLocked` 只剩根上没锁、白名单里有锁的形态。两次扫描都在
    // `with_scan_cache` 里，与判定、预检共用同一遍 `svn status`。锁内复核调的也是本函数，所以
    // 预览之后才变成这样的，执行时同样在动手前拦下。
    let wcs = enumerate_wcs(repo_root, scope.whitelist())?;
    let in_progress = match find_operation_in_progress(repo_root, &wcs)? {
        Some(p) => Some(p),
        None => {
            let dirty = read_dirty(repo_root, &check_targets(scope.roots(), &wcs))?;
            incomplete_in_scan(repo_root, &dirty).map(InProgress::Incomplete)
        }
    };
    let incomplete = match in_progress {
        Some(InProgress::Locked(dir)) => return Err(wc_locked(&[dir])),
        Some(InProgress::Incomplete(dir)) => Some(dir),
        None => None,
    };

    // 第 2 条（完整 nodeRevs）。SVN 侧有新内容不拒绝，交给执行时接管（计划 A16）：
    // 在 TortoiseSVN 里对项目根点 update、只提交不更新、只更新某个子目录，都是日常，不是异常。
    // 计划 Task 5 起 `rebuild_baseline` 能录混合版本，A16 推广到任何 `ExternallyAdvanced`
    // （分析 §6.2 末条「A16 的整体前进成为 ExternallyAdvanced 的特例」）
    let (status, nodes) = check_sync_with_nodes(repo_root)?;
    let uniform = uniform_forward_rev(&status, &nodes);
    let catch_up_rev = match &status.verdict {
        // 整体前进、但 W-file 内容都没变（只动了白名单外的文件）：照旧接管，与改造前一致
        SyncVerdict::InSync => uniform,
        SyncVerdict::ExternallyAdvanced { removed, added, .. } => Some(match uniform {
            Some(n) => n,
            None => {
                floor_after_catch_up(repo_root, &baseline_oid, &status, &nodes, removed, added)?
            }
        }),
        // 原来落进下面那条「基线已经失同步」：说法不对，用户也不知道该做什么（事故报告第 ⑥ 条）
        SyncVerdict::WcLocked { dirs } => {
            let abs: Vec<String> = dirs.iter().map(|d| abs_dir(repo_root, d)).collect();
            return Err(wc_locked(&abs));
        }
        _ => {
            if let Some(dir) = &incomplete {
                return Err(wc_incomplete(dir));
            }
            return Err(GitError::new(
                "sync_in_out_of_sync",
                format!(
                    "基线已经失同步（白名单 revision {:?}，基线记的是 r{}）。\
                     工作副本被退回到了基线之前——这种状态「更新」不能自动接管，\
                     否则会把外部的改动当成服务器的内容录进基线。请先处理顶部的失同步横幅。",
                    status.node_revs, status.baseline_rev
                ),
            ));
        }
    };
    if let (Some(dir), Some(_)) = (&incomplete, catch_up_rev) {
        return Err(wc_incomplete(dir));
    }

    // 第 6 条后半：当前磁盘的纳入集合预检（§6.3.1）。放在 update 之前，是为了
    // 让「工作树里一个 `.gitignore` 挡住了 W-file」这种问题在动手前暴露——
    // 否则要到 S7 才炸，那时 svn update 已经做完，用户卡在 svn/base 上。
    precheck_include_set(
        repo_root,
        &scope,
        "更新前的检查没通过：按当前的忽略规则，git 将要收进来的文件与配置声明的不一致。\
         还没开始更新，什么都没有改动。",
        "本应用在这个仓库上绕不开它们，这次请改用 TortoiseSVN 更新。",
    )?;

    if let Some(asked) = asked {
        return Ok(SyncInPreview {
            orig_branch,
            orig_head,
            baseline_oid,
            baseline_rev: status.baseline_rev,
            target_rev: asked.target_rev,
            catch_up_rev,
        });
    }

    // 第 4、5 条：走网络，放最后
    let xml = run_svn(repo_root, &["status", "-u", "--xml"]).map_err(|e| {
        GitError::new(
            "sync_in_server_unreachable",
            format!(
                "问服务器「这次会更新哪些文件」失败了，没有做任何修改。svn 原话：{}",
                e.message
            ),
        )
    })?;
    let st = parse_update_status(&xml)?;
    // 整批判一次：「尊重 .gitignore」时每次判定都是一次 git 子进程
    let w_files = scope.filter(st.entries.iter().map(|e| e.path.as_str()))?;
    // 原来这里还收集「git 不管、本地改过、这次 update 又会碰到的文件」，非空就要用户在确认框里对着红色
    // 清单确认（2026-09-12 §7.2 第 5 条）。设计 2026-12-05 §5.3 有意去掉了它：svn update 不丢本地改动
    // （自动合并、冲突留 `.mine`、树冲突留本地文件，Task 0 实测），白名单外的冲突也不再卡住更新，
    // 那份清单只剩「可能要去 TortoiseSVN」的预告。冲突、撞名、文件被占用三项照旧在动手前拦
    // 这次 update 会在这些路径上新增、删除或替换节点（不只是改内容）
    let structural: std::collections::HashSet<&str> = st
        .entries
        .iter()
        .filter(|e| {
            matches!(
                e.repos_item.as_deref(),
                Some("added" | "deleted" | "replaced")
            )
        })
        .map(|e| e.path.as_str())
        .collect();
    let mut conflicted = Vec::new();
    let mut add_collisions = Vec::new();
    for e in &st.entries {
        if e.is_conflicted() {
            // 分组只为文案（设计 2026-11-28 §2.2）：哪一种都照旧拒绝
            conflicted.push(SvnConflict::classify(repo_root, e, &w_files, scope.roots()));
            continue;
        }
        if w_files.contains(&e.path) {
            // 已 `svn add` 未提交的新文件，S4 放过它（`svn_sync_in::s4_counts_as_modified`）。
            // 但服务器这次在它本身或任何一级祖先目录上新增 / 删除 / 替换了节点时，S5 会留下
            // 树冲突，回退时磁盘上的东西既不是 git 写的也不是基线的，回不去，用户卡在记录上
            // （fixture 实测；独立 review 第 1–3 条：同名文件、同名目录、父目录被删）。只能在动手前拦。
            //
            // 剩余窗口：锁内复核（`run_sync_in` 里再跑一遍本函数）到 S5 之间有人提交了同一路径，
            // 仍会落到这条路上。S5 不带 `-r`，窗口只有几秒
            let path = e.path.as_str();
            let locally_added =
                e.item == "added" || (e.item == "missing" && e.revision == Some(-1));
            if locally_added
                && (structural.contains(path)
                    || ancestor_dirs(path).any(|d| structural.contains(d)))
            {
                add_collisions.push(e.path.clone());
            }
            // git 管着，S1 会压进 stash
        }
    }
    if !conflicted.is_empty() {
        // 冲突还在时 svn 会跳过这个文件、让它停在旧 revision，解决的就成了对旧版本的冲突
        // （预研 2026-11-25 §5.2 实测）。所以先解决再更新
        return Err(GitError::new(
            "sync_in_svn_conflicted",
            format!(
                "这次没有更新，什么都没改动。工作副本里有 SVN 冲突还没处理：冲突的文件 svn update 会跳过，\
                 它会停在旧版本上。请先解决，再点「更新」。\n\n{}",
                crate::engine::svn_conflict::describe_groups(
                    &conflicted,
                    "请用 TortoiseSVN 解决（Resolve）。",
                )
            ),
        ));
    }
    if !add_collisions.is_empty() {
        return Err(GitError::new(
            "sync_in_added_collides",
            format!(
                "这次没有更新，什么都没改动。下面这些文件你在本地新建、已经 svn add 还没提交，\
                 而服务器这次在同一位置（同名文件，或它所在的目录）新增、删除或替换了内容：\n{}\n\
                 直接更新会留下 SVN 树冲突。请先把自己的这几个文件挪到别处，并在 TortoiseSVN 里\
                 对它们「撤销添加」，更新完再把内容放回去或合进服务器那份。",
                list_paths(&add_collisions)
            ),
        ));
    }
    refuse_files_in_use(repo_root, &st.entries)?;
    let target_rev = st
        .against
        .ok_or_else(|| GitError::new("svn_xml", "svn status -u 没有给出 <against revision>"))?;

    Ok(SyncInPreview {
        orig_branch,
        orig_head,
        baseline_oid,
        baseline_rev: status.baseline_rev,
        target_rev,
        catch_up_rev,
    })
}

/// 接管之后基线的 floor：重建录的树 = 基线树 − 消失的 + 外部新增的（本地新增的不进树），
/// floor 取这些文件与白名单内目录的节点 revision 的最小值（与 `svn_nodes::compute_map`
/// 同一规则）。
///
/// 只给确认框展示，不参与任何判定：真正的 floor 由重建时的映射决定，接管之后的锁内复核
/// 照常再跑一遍。一个节点都没有时退回旧 floor。
fn floor_after_catch_up(
    repo_root: &str,
    baseline_oid: &str,
    status: &crate::engine::svn_sync::SyncStatus,
    nodes: &[crate::engine::svn_nodes::NodeStatus],
    removed: &[String],
    added: &[crate::engine::svn_sync::ExternalChange],
) -> Result<u64> {
    let mut files = crate::engine::svn_sync::tree_files(repo_root, baseline_oid)?;
    for r in removed {
        files.remove(r);
    }
    files.extend(added.iter().map(|a| a.path.clone()));
    Ok(nodes
        .iter()
        .filter(|n| files.contains(&n.path))
        .filter_map(|n| n.node_rev)
        .chain(
            crate::engine::svn_nodes::dir_revs(nodes)
                .into_iter()
                .map(|(_, n)| n),
        )
        .min()
        .unwrap_or(status.baseline_rev))
}

/// 计划 A16 的「整体前进」：基线是单值，且白名单里**所有**节点（含目录）都停在同一个
/// 比它新的 revision 上。返回那个 revision。
///
/// 判定上它可能是 `ExternallyAdvanced`（有 W-file 内容变了），也可能是 `InSync`
/// （只动了白名单外的文件）。后者照旧接管：录出的基线树不变，只是标签跟上了 rN，
/// 与改造前的行为一致。计划 Task 5 起前者之外的 `ExternallyAdvanced` 也接管，
/// 这里只负责「接管到哪个 revision」的那个数字。
fn uniform_forward_rev(
    status: &crate::engine::svn_sync::SyncStatus,
    nodes: &[crate::engine::svn_nodes::NodeStatus],
) -> Option<u64> {
    if status.base.newer != 0 || status.base.gone != 0 {
        return None;
    }
    let revs: std::collections::BTreeSet<u64> = nodes.iter().filter_map(|n| n.node_rev).collect();
    match revs.iter().collect::<Vec<_>>().as_slice() {
        [&n] if n > status.baseline_rev => Some(n),
        _ => None,
    }
}

/// §7.3.2 的 merge 门槛：`target..tip` 必须是线性的。
///
/// **查询失败不能当成空集合**——那等于把「没检查」报成「检查通过」。
pub fn assert_linear(repo_root: &str, target: &str, tip: &str) -> Result<()> {
    // 空 OID 会让区间退化成 `..tip`（= `HEAD..tip`），查的就不是我们以为的那段了
    for oid in [target, tip] {
        if oid.len() != 40 || !oid.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(GitError::new(
                "sync_in_merge_check_failed",
                format!("merge 门槛拿到的不是一个完整 OID：`{oid}`"),
            ));
        }
    }
    let range = format!("{target}..{tip}");
    let (code, out) = run_git_code(repo_root, &["rev-list", "--merges", &range])?;
    if code != 0 {
        return Err(GitError::new(
            "sync_in_merge_check_failed",
            format!(
                "检查待重放区间 {range} 里有没有 merge 失败了（rev-list 退出 {code}）。\
                 查不成不等于没有 merge，所以这里停下。"
            ),
        ));
    }
    let merges: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if !merges.is_empty() {
        return Err(GitError::new(
            "sync_in_merge_in_range",
            format!(
                "你的分支上、基线之后有 merge commit：\n{}\n\
                 更新要把这些提交重放到新基线上，而普通 rebase 会跳过 merge——\
                 只存在于 merge 结果里的改动可能无声地消失。本版本不自动重放 merge 历史。\
                 请保留原分支，自己把历史整理成线性的（比如在新分支上逐个 cherry-pick），\
                 再回来更新。",
                merges.join("\n")
            ),
        ));
    }
    Ok(())
}

/// git 不在任何未完成的操作里，索引也没有未合并条目。
///
/// `code` / `verb` 由调用方给：同一个判断，「更新」与「交付」各报各的码与文案。
pub(crate) fn check_git_idle(repo_root: &str, code: &str, verb: &str) -> Result<()> {
    let dir = git_dir(repo_root)?;
    let busy = [
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ];
    for (marker, what) in busy {
        if dir.join(marker).exists() {
            return Err(GitError::new(
                code,
                format!("git 正处在一次没做完的 {what} 里。请先完成或中止它，再{verb}。"),
            ));
        }
    }
    if !unmerged_paths(repo_root)?.is_empty() {
        return Err(GitError::new(
            code,
            format!("暂存区里有未解决的冲突。请先解决（或 `git restore --staged`）再{verb}。"),
        ));
    }
    Ok(())
}

/// 第 3 条：HEAD 必须附着在分支上，且不是基线分支。返回分支名。
fn attached_branch(repo_root: &str) -> Result<String> {
    let Some(branch) = current_branch(repo_root)? else {
        let at = rev_parse(repo_root, "HEAD").unwrap_or_default();
        return Err(GitError::new(
            "sync_in_detached_head",
            format!(
                "HEAD 没有附着在分支上（停在 {}）。更新要把一个分支重放到新基线上，\
                 detached HEAD 没有分支可搬。请 `git switch -c <新分支名>` 或切回原来的分支。",
                short(&at)
            ),
        ));
    };
    if branch == BASELINE_BRANCH {
        return Err(GitError::new(
            "sync_in_on_baseline",
            format!(
                "当前在基线分支 `{BASELINE_BRANCH}` 上。基线由本应用维护，请先切回你的工作分支再更新。"
            ),
        ));
    }
    Ok(branch)
}

/// 当前分支名；detached 时 `None`。
///
/// 不用 `--short`（PR #49 review #1，实测）：有同名 tag 时它为了消歧义给出
/// `heads/work`，拿这个名字去 `git checkout` 会退出 0 却让 HEAD detached，
/// 拼成 `refs/heads/heads/work` 也对不上 rebase 的 head-name。取完整 ref 自己剥前缀。
pub(crate) fn current_branch(repo_root: &str) -> Result<Option<String>> {
    let head = crate::engine::git_read::symbolic_head(repo_root)?;
    Ok(
        match head.as_deref().and_then(|h| h.strip_prefix("refs/heads/")) {
            Some(name) if !name.is_empty() => Some(name.to_string()),
            _ => None,
        },
    )
}

/// `git rev-parse --verify <rev>` 的完整 OID。
pub(crate) fn rev_parse(repo_root: &str, rev: &str) -> Result<String> {
    crate::engine::git_read::resolve(repo_root, rev)?.ok_or_else(|| {
        GitError::new(
            "git_cli",
            format!("fatal: Needed a single revision（{rev}）"),
        )
    })
}

/// 索引里未合并的路径（冲突态）。
pub(crate) fn unmerged_paths(repo_root: &str) -> Result<Vec<String>> {
    crate::engine::git_read::unmerged_paths(repo_root)
}

/// 当前磁盘上的纳入集合预检：按录基线的同一口径，预言 git 会收哪些文件，与配置声明的比。
///
/// # 原来走真的 `git add`、不套脏清单修正，会误报（2026-11-25 用户现场）
///
/// 原来的期望集合是「磁盘上白名单内、扩展名匹配的所有文件」，传给核对的修正清单是空的。
/// 于是 SVN 忽略 / 未版本控制的编译产物（工具目录 `obj/` 下的 `AssemblyInfo.cs`）也算进了
/// 期望集合；SVN 里早就有的 `.gitignore` 写着 `obj/`，git 不收它们，就报 69 个「应当被跟踪、
/// 实际没有」。而录基线时 `classify` 把这些文件判成 [`crate::engine::svn_dirty::Fix::Drop`]、两边都剔掉，最终核对
/// 本来会放行——拦下来没有保护任何东西，用户只能改用 TortoiseSVN 更新。
///
/// 现在与建库 / 重建基线的预检（`svn_init::dry_run_before_add`）同一套：`read_dirty` →
/// `classify` → `explained_paths` → [`dry_run_include_set_titled`]。顺带不再写对象，更快。
///
/// # 只负责早点失败
///
/// 录进基线的只认 `git add` 之后的最终核对（`verify_include_set_listing`），那道没动。
/// 预言与真实 `git add` 分叉时，这里放行而最终核对才拦——那时更新的 svn update 已经做完；
/// 建库与重建基线从 2026-10-28 起就在用这道预言。
///
/// `classify` 认不出的工作副本状态（复制子树来源不明、`svn add` 后又删掉且说不清来历等）
/// 原来要到 svn update 之后录基线时才报，现在在这里就报——同一个错误，提前到动手之前。
///
/// # `incomplete` 的目录不交给 `classify`
///
/// update 被打断、用户照提示跑了 `svn cleanup` 之后，白名单里的目录停在 `item="incomplete"`
/// （2026-11-25 fixture 实测：`Code` 本身就是）。`classify` 不认识它，会报
/// `svn_dirty_unknown_item`「假基线」——在这里是误伤：更新接下来的 `svn update` 正好把它
/// 补齐，要接管时重建基线的 P3 也会用它自己的话拦下。改造前这道预检不看脏清单，这种
/// 工作副本照常走到那两步。`incomplete` 是目录状态，里面的文件各有各的 item，照常分类。
///
/// `versioned_tail` 见 [`dry_run_include_set_titled`]。
pub(crate) fn precheck_include_set(
    repo_root: &str,
    scope: &WScope,
    headline: &str,
    versioned_tail: &str,
) -> Result<()> {
    let wcs = enumerate_wcs(repo_root, scope.whitelist())?;
    let targets = check_targets(scope.roots(), &wcs);
    let mut dirty = read_dirty(repo_root, &targets)?;
    dirty.retain(|e| e.item != "incomplete");
    let fixes = classify(&dirty)?;
    let touched = explained_paths(&fixes, scope)?;
    let nested = NestedGit::from_dirty(repo_root, &dirty);
    dry_run_include_set_titled(
        repo_root,
        headline,
        versioned_tail,
        scope,
        &fixes,
        &touched,
        &nested,
    )
}

/// 判定里的相对目录（`.` 是工作副本根）换成正斜杠绝对路径。
fn abs_dir(repo_root: &str, rel: &str) -> String {
    let root = repo_root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    match rel {
        "" | "." => root.to_string(),
        d => format!("{root}/{d}"),
    }
}

/// 给人看的路径：用户要把它粘进 TortoiseSVN，Windows 上换成反斜杠。
fn shown(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.to_string()
    }
}

/// 开头那句。不说「什么都没改动」（独立 review）：要先跟上基线时，锁内复核是在重建基线之后又跑的
/// 一次，那时 `svn/base` 可能已经跟上了。文件和分支确实都还没动。
const NOT_STARTED: &str = "这次没有开始更新，你的文件和分支都还没动。";

/// 工作副本上有没释放的写锁。`dirs` 是被锁的目录，正斜杠绝对路径。
///
/// 写明是哪个目录、对它跑（独立 review）：锁在嵌套的 external 里时，对项目根 Clean up 不一定
/// 下沉到 external 里面，只说「对工作副本根目录」用户照做了锁还在。
fn wc_locked(dirs: &[String]) -> GitError {
    const SHOWN: usize = 5;
    let mut list: Vec<String> = dirs
        .iter()
        .take(SHOWN)
        .map(|d| format!("  - {}", shown(d)))
        .collect();
    if dirs.len() > SHOWN {
        list.push(format!("  …还有 {} 个", dirs.len() - SHOWN));
    }
    GitError::new(
        "sync_in_wc_locked",
        format!(
            "{NOT_STARTED}工作副本被 SVN 锁着：上一次 SVN 操作没做完，或者 TortoiseSVN、\
             IDE（Rider、IDEA）的 SVN 操作还在进行。等它结束；如果已经没有 SVN 操作在跑，\
             在 TortoiseSVN 里对下面的目录右键 → Clean up，再点「更新」：\n{}",
            list.join("\n")
        ),
    )
}

/// 上一次 svn update 没跑完，而这次要先把基线跟上（或判定已经接管不了）。`dir` 是停在
/// incomplete 的那个目录，正斜杠绝对路径。
fn wc_incomplete(dir: &str) -> GitError {
    let dir = shown(dir);
    GitError::new(
        "sync_in_wc_incomplete",
        format!(
            "{NOT_STARTED}上一次 svn update 没跑完，`{dir}` 还停在 incomplete：有些文件没更新到位。\
             这次要先按服务器原版把基线跟上，没跑完的工作副本录不了基线。\n\n\
             请在 TortoiseSVN 里对 `{dir}` 右键 → SVN Update，让它跑完，再回来点「更新」。\
             只跑 Clean up 不够：它清掉的是锁，incomplete 会原样留着。\n\n\
             补齐之后，对照一下 TortoiseSVN 里显示为修改、而你没有改过的 git 管文件：\
             上一次被打断的 update 可能把它们留成了旧内容。"
        ),
    )
}

/// 这次 update 要换掉的本地文件有没有被别的程序开着（2026-11-30 事故）。
///
/// svn 用 rename 覆盖替换文件，目标有句柄开着就拒绝（E720005），重试约 26 秒后停在半路，工作区停在
/// 服务器原版上。预览和锁内复核都走这里，所以动手前会再查一遍；查完之后才打开的文件拦不住，由
/// `svn_sync_in` 的失败路径兜底。
///
/// 只查服务器会改内容（`modified` / `replaced`）或改属性的：服务器删除一个以「读写删」共享开着的
/// 文件时 update 立即成功（2026-11-30 实测）。
fn refuse_files_in_use(repo_root: &str, entries: &[UpdateStatusEntry]) -> Result<()> {
    if in_use_probe_skipped() {
        return Ok(());
    }
    let incoming: Vec<&str> = entries
        .iter()
        .filter(|e| {
            matches!(e.repos_item.as_deref(), Some("modified" | "replaced"))
                || e.repos_props.as_deref() == Some("modified")
        })
        .map(|e| e.path.as_str())
        .collect();
    let root = std::path::Path::new(repo_root);
    let held = crate::engine::file_lock::held_files(root, &incoming);
    if held.is_empty() {
        return Ok(());
    }
    let list = crate::engine::file_lock::list_held(root, &held);
    log::warn!(target: "sync_in", "{repo_root}：这次要换的文件被占着：\n{list}");
    Err(files_in_use(&format!(
        "{NOT_STARTED}下面这些文件这次要换成服务器上的新版本，但正被别的程序开着，svn update 换不掉它们，\
         会卡在半路。关掉它们（或关掉打开它们的程序），再点「更新」：\n{list}"
    )))
}

/// 「文件被占着」的错误，事前拦截与失败后的 Clean up 共用一个错误码，前端据此给同一种下一步。
pub(crate) fn files_in_use(message: &str) -> GitError {
    GitError::new("sync_in_files_in_use", message)
}

#[cfg(debug_assertions)]
thread_local! {
    static SKIP_IN_USE_PROBE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 测试接缝：让本线程跳过 [`refuse_files_in_use`]，才造得出「update 进行中文件被占」的现场
/// （事前拦截会在动手前就拦下）。只在 debug 构建里有；线程级，并行的其它测试不受影响。
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn skip_in_use_probe_on_this_thread(skip: bool) {
    SKIP_IN_USE_PROBE.with(|c| c.set(skip));
}

fn in_use_probe_skipped() -> bool {
    #[cfg(debug_assertions)]
    {
        SKIP_IN_USE_PROBE.with(std::cell::Cell::get)
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// 路径清单给人看：最多 20 条，多了说还有几条。`svn_sync_in` 也用它。
pub(crate) fn list_paths(paths: &[String]) -> String {
    let mut s: Vec<String> = paths.iter().take(20).map(|p| format!("  - {p}")).collect();
    if paths.len() > 20 {
        s.push(format!("  …还有 {} 条", paths.len() - 20));
    }
    s.join("\n")
}

pub(crate) struct LocalBranch {
    pub name: String,
    pub oid: String,
    pub upstream: bool,
}

pub(crate) fn local_branches(repo: &str) -> Result<Vec<LocalBranch>> {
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
