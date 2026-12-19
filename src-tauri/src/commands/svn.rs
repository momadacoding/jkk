//! SVN 混合仓库的初始化、重建与体检入口（Phase 1b）。
//!
//! # ⚠️ 三个会改磁盘的命令
//!
//! `svn_init_hybrid` 会在用户的 SVN 工作副本里创建 `.git`，`svn_rebuild_baseline`
//! 会移动基线指针。`AGENTS.md` §7.3 要求签名改动必须实际跑一次 `pnpm tauri dev`
//! 验证——对这三个来说那不是形式。
//!
//! # 参数名的 snake_case ↔ camelCase 转换没有编译期检查
//!
//! Tauri 把 Rust 侧的 `snake_case` 参数名转成 JS 侧的 `camelCase`，写错只会在运行时
//! 静默失败或报「参数缺失」。返回类型同理，全部结构体都带
//! `#[serde(rename_all = "camelCase")]`，并在 `tests/svn_backend.rs` 里用断言钉住
//! 序列化后的字段名。

use crate::engine::svn_config::{read_config, set_svn_user};
use crate::engine::svn_extend::{
    append_extensions, interrupted, preview_extensions, settle_interrupted, AppendReport,
    ExtensionsPreview,
};
use crate::engine::svn_externals::PinnedExternal;
use crate::engine::svn_follow::branches_behind;
use crate::engine::svn_follow_mark::{
    svn_user_info, wc_db_stamps, write_mark, SvnUserInfo, WcDbStamp,
};
use crate::engine::svn_health::Health;
use crate::engine::svn_init::{
    check_current_baseline, eol_status, init_hybrid_with, init_preflight, migrate_eol,
    pinned_externals, rebuild_or_recover_baseline, EolStatus, GitignoreChoice, InitPreflight,
    InitReport, InitRequest, RebuildReport,
};
use crate::engine::svn_journal::{Flow, Phase};
use crate::engine::svn_lock::LockHolder;
use crate::engine::svn_log::{fetch_log, read_log, LogPage};
use crate::engine::svn_mismatch::{find_baseline_mismatch, BaselineMismatch};
use crate::engine::svn_server_set::{audit_server_set_at_baseline, ServerAudit};
use crate::engine::svn_sync::{check_sync, read_root_revs, RootRev, SyncStatus};
use crate::engine::svn_sync_in::new_opid;
use crate::engine::tsvn_hooks::{
    desired_entries, judge_health, parse_hooks, plan_registration, read_hooks_value,
    registered_value, registration_roots, try_unregistered_value, write_hooks_value, HookEntry,
    HookHealth,
};
use crate::engine::{svn_journal, svn_lock};
use crate::error::GitError;
use crate::vcs::{detect_repo_kind, RepoKind};

/// 向导第 2 步：前置校验 P1–P4，再查起作用的 `.gitignore`。**什么都不创建**。
///
/// 向导在用户确认白名单之后、真正动手之前调它，把「能不能建」这件事先告诉用户。
/// 查 `.gitignore` 要知道扩展名（「起作用」只算挡住了 W-file 的），所以多收一个
/// `extensions`——前端 invoke 参数名同为 `extensions`（AGENTS.md §7.3）。
#[tauri::command(async)]
pub fn svn_preflight_check(
    path: String,
    whitelist: Vec<String>,
    extensions: Vec<String>,
) -> Result<InitPreflight, GitError> {
    init_preflight(&path, &whitelist, &extensions)
}

/// 走完整个初始化向导。任何一步失败都会把本次创建的 `.git` 删干净（连同改过名的
/// `.gitignore` 一起改回）。
///
/// `respect_gitignore` 在前端是 `respectGitignore`；`acknowledged` 是第 3 步展示过的
/// `.gitignore` 相对路径，后端拿它与此刻查到的对账（2026-10-28 设计 §3）。
#[tauri::command(async)]
pub fn svn_init_hybrid(
    path: String,
    whitelist: Vec<String>,
    extensions: Vec<String>,
    respect_gitignore: bool,
    acknowledged: Vec<String>,
) -> Result<InitReport, GitError> {
    init_hybrid_with(
        &InitRequest {
            repo_root: path,
            whitelist,
            extensions,
        },
        &GitignoreChoice {
            respect: respect_gitignore,
            acknowledged,
        },
    )
}

/// 重建基线 R1–R5。全程不动 HEAD、不动真实索引、不动磁盘。
#[tauri::command(async)]
pub fn svn_rebuild_baseline(path: String) -> Result<RebuildReport, GitError> {
    // 它移动 `svn/base` 指针——正是一次同步全程依赖的那个指针（spec §5.1）。
    // 不走 `trait Vcs`，所以 `vcs/svn.rs` 上的守卫拦不到，必须自己挡一道
    let _lock = hold_for_baseline_move(&path)?;
    // 基线丢失时从零录一条，这是丢失之后唯一的出路（第 70 条）
    rebuild_or_recover_baseline(&path)
}

/// 现在的扩展名清单：「纳入更多扩展名」框打开时显示。只读配置文件。
///
/// JS 侧：`invoke('svn_extensions', { path })`。
#[tauri::command(async)]
pub fn svn_extensions(path: String) -> Result<Vec<String>, GitError> {
    // 上一次纳入没收尾时先收拾（拿锁），框里显示的清单才和基线对得上。没有备份时纯读、不拿锁，
    // 同步进行中也能打开框
    if interrupted(&path) {
        let _lock = hold_for_baseline_move(&path)?;
        settle_interrupted(&path)?;
    }
    Ok(read_config(&path)?.extensions)
}

/// 「纳入更多扩展名」的预览（计划 2026-12-03 §4.1）。**纯读**：本地 `svn status`，不联网、不写文件。
///
/// JS 侧：`invoke('svn_extensions_preview', { path, extensions })`。同步进行中报 `sync_in_progress`，
/// 理由同 [`svn_sync_status`]。
#[tauri::command(async)]
pub fn svn_extensions_preview(
    path: String,
    extensions: Vec<String>,
) -> Result<ExtensionsPreview, GitError> {
    if detect_repo_kind(&path) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，没有扩展名清单可改。",
        ));
    }
    let _read = svn_lock::background_read(&path)?;
    preview_extensions(&path, &extensions)
}

/// 纳入更多扩展名：写配置、重新生成 exclude、重建基线（计划 2026-12-03 §4.2）。失败时配置与 exclude
/// 原样还原。不动 HEAD、索引和磁盘；当前分支随后由前端发起的「跟进」移到新基线上。
///
/// JS 侧：`invoke('svn_append_extensions', { path, extensions })`。**前端必须先过确认框**：它移动
/// `svn/base` 指针，与 [`svn_rebuild_baseline`] 同等分量。
#[tauri::command(async)]
pub fn svn_append_extensions(
    path: String,
    extensions: Vec<String>,
) -> Result<AppendReport, GitError> {
    let _lock = hold_for_baseline_move(&path)?;
    append_extensions(&path, &extensions)
}

/// 移动基线之前拿同步锁，**持到命令结束**（PR #49 Codex review #3）。
///
/// 原先是「先看一眼锁、再干活、干活时不持锁」：看完之后开始的一次同步会收起 WIP、
/// 写 journal，然后被移走的基线挡在半路（它按旧 OID 条件更新 `svn/base`）。
/// 拿锁本身就包含了「有人正在同步就拒绝」。
///
/// journal 查两次：
/// - 拿锁**之前**：未收尾的同步多半是崩溃留下的，锁文件还在。先拒掉，
///   不为一次注定被拒的操作去接管那把残锁。
/// - 拿锁**之后**：查与拿之间可能刚有一次同步停在冲突上——冲突出口会放开锁、留着 journal。
///
/// 仓库类型最先查：锁文件落在 `.git` 里，`acquire` 会替不存在的 `.git` 建目录。
/// 对着一个没建过库的 SVN 工作副本，那会留下一个空 `.git`，§6.1 随后把它认成
/// `SvnSuspicious`，建库被拒（与 `migrate_eol` 开头那条同一理由）。
///
/// `pub` 是给集成测试的：在持锁期间发起一次同步，确认它被拒。
pub fn hold_for_baseline_move(path: &str) -> Result<svn_lock::SyncLock, GitError> {
    if detect_repo_kind(path) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，没有基线可动。",
        ));
    }
    refuse_while_unfinished(path)?;
    // opid 只用于「正忙」时给人看持有者是谁；带上前缀，一眼能看出不是一次更新。
    // 横幅靠这个前缀换文案，与 `svnJournal.ts::BASELINE_MOVE_OPID_PREFIX` 逐字对齐
    let lock = svn_lock::acquire(path, &format!("baseline-{}", new_opid()))?;
    refuse_while_unfinished(path)?;
    Ok(lock)
}

/// 有未收尾的同步记录时拒绝移动基线（PR #49 review 第四轮 P1-1 的纵深防御）。
///
/// `assert_not_syncing` 只看锁，而冲突出口会**放开锁**、留着 journal——那段时间里
/// 本次同步的继续 / 放弃都以本次发布的基线为准，挪动它只会让继续与放弃都走不通。
/// 界面在未收尾时已经藏起了重建 / 迁移入口，这里不靠界面。
fn refuse_while_unfinished(path: &str) -> Result<(), GitError> {
    if let Some(j) = svn_journal::read(path)? {
        if j.flow == crate::engine::svn_journal::Flow::GroupCommit {
            return Err(GitError::new(
                "svn_group_commit_unfinished",
                "按组提交没有收尾，基线正被它依赖着。请先在顶部横幅上点「恢复」，再重建基线。",
            ));
        }
        return Err(GitError::new(
            "sync_in_unfinished",
            "上一次同步还没有收尾，基线正被它依赖着。请先在顶部横幅上选择「继续」或\
             「放弃」，再重建基线。",
        ));
    }
    Ok(())
}

/// 体检当前基线。rev 取自基线自己的 trailer，所以这里**能**报出 `Lying`。
///
/// 三种结果都通过 `Ok` 返回，不是 `Err`：「没能验证」（断网、认证、URL 不可达）
/// 与「验证不通过」必须分开，把前者当成后者会让离线场景寸步难行（spec §6.8.6）。
#[tauri::command(async)]
pub fn svn_check_baseline(path: String) -> Result<Health, GitError> {
    check_current_baseline(&path)
}

/// 「jkk 与 TortoiseSVN 看法不一致」的文件（设计 2026-11-25 §6）：git 说改了、SVN 说没改、
/// 分支提交没碰过。**纯读**，本地 `svn status`，不联网。
///
/// 前端只在失同步判定为同步、分支不落后基线、没有未收尾的同步时调它
/// （`svnSync.ts::mismatchCheckApplies`），别的时刻这条判据会误报。
#[tauri::command(async)]
pub fn svn_baseline_mismatch(path: String) -> Result<BaselineMismatch, GitError> {
    find_baseline_mismatch(&path)
}

/// 行尾规则的安装状态（spec §7.3.0）。打开仓库时读一次。
///
/// **纯读。** 规则缺失意味着这个仓库的基线是在旧的行尾设置下录的，要走一次
/// `svn_migrate_eol`；但那必须由用户确认后触发，侦测本身一个字节都不写——
/// 只装规则不重建会把仓库留在潜伏故障状态。
#[tauri::command(async)]
pub fn svn_eol_status(path: String) -> Result<EolStatus, GitError> {
    eol_status(&path)
}

/// 走一次行尾迁移：装规则 + 重录基线（spec §7.3.0）。
///
/// **前端必须先过确认框**：这会移动 `svn/base` 指针，与 `svn_rebuild_baseline`
/// 同等分量。重建失败时规则会被还原，仓库回到原状。
#[tauri::command(async)]
pub fn svn_migrate_eol(path: String) -> Result<RebuildReport, GitError> {
    // 同 `svn_rebuild_baseline`：它也移动基线指针。`migrate_eol` 自带的
    // `MigrationLock` 只防本命令自己的并发，防不了「同步正在跑」
    let _lock = hold_for_baseline_move(&path)?;
    migrate_eol(&path)
}

/// 当前仓库里被 `-r` 钉死、且与白名单有交集的 external。
///
/// spec §6.5.3 第 3 条要求 pinned 模式的残余风险**UI 常驻说明**——常驻就意味着
/// 界面每次打开这个仓库都得能拿到这份清单，光在初始化向导里显示一次不算。
///
/// 不是混合仓库时返回空列表而不是报错：调用方是「打开仓库」那条热路径，
/// 普通 git 仓库走到这里是正常的，不该在那儿制造一条错误。
///
/// ⚠️ 它要跑 `svn propget -R`，在几万文件的工作副本上不便宜。调用方**不要 await**
/// （对齐 `refreshPullRequests` 的做法）。
#[tauri::command(async)]
pub fn svn_pinned_externals(path: String) -> Result<Vec<PinnedExternal>, GitError> {
    pinned_externals(&path)
}

// ═══════════════════════════════════════════════════════════════════════════
// Phase 1c：失同步状态、SVN 历史、服务器侧核对
//
// 这一组**全部只读**，一条 SVN 写命令都不发。
// ═══════════════════════════════════════════════════════════════════════════

/// 完整的失同步校验（spec §6.6.3 的**第二档**）。
///
/// 纯本地读（`svn status` / `svn info`），不走网络。时机：打开仓库、HEAD 变了，以及第一档
/// 的 [`svn_wc_db_stamps`] 报告「有人动过」之后。
///
/// 同步（更新、交付）进行中直接报 `sync_in_progress`，不发 svn 命令：`svn status` 要读整个 wc.db，
/// 正在写库的 `svn update` 等锁超时就报 E200033、跑到一半退出（2026-11-27 事故报告第 ① 条）。
/// 前端照「检测失败」处理：横幅保留上一次的结论、不记戳，锁放开后下一次检测重跑。登记活到检测
/// 做完，这期间开始的同步拿锁后会等它（`svn_lock::background_read`）。只挡这个命令入口，同步
/// 流程自己在锁内调 `check_sync` 不受影响。
#[tauri::command(async)]
pub fn svn_sync_status(path: String) -> Result<SyncStatus, GitError> {
    settle_interrupted_append(&path);
    let _read = svn_lock::background_read(&path)?;
    check_sync(&path)
}

/// 上一次「纳入更多扩展名」中途退出（最常见的是重建跑到一半关了窗口）时，配置与 exclude 已经换了、
/// 基线没换，三者里两者一致，纳入集合核对不报错，没有任何地方提示，新纳入的文件挂成未跟踪
/// （第二轮 review 第 M-A 条）。打开仓库、刷新都会来查同步状态，在这里顺手收拾。
///
/// 尽力而为：拿不到锁（纳入正在跑、别的同步在跑）就留到下一次；收拾失败只记日志，不让同步状态
/// 跟着失败。认不出备份的情况由打开框（[`svn_extensions`]）把原因摆出来。拿锁在
/// `background_read` 之前：反过来会等到自己登记的读上。
fn settle_interrupted_append(path: &str) {
    if !interrupted(path) {
        return;
    }
    let settled = hold_for_baseline_move(path).and_then(|lock| {
        let r = settle_interrupted(path);
        drop(lock);
        r
    });
    if let Err(e) = settled {
        log::warn!(
            "没能收拾上一次纳入扩展名留下的备份：[{}] {}",
            e.code,
            e.message
        );
    }
}

/// 每个工作副本根的 revision。
///
/// **前端已不再调用**（计划 2026-11-08 Task 1）：它原来是第一档，挂在高频的 `repo-changed`
/// 上，但每次都重新枚举工作副本，并不便宜（见 [`read_root_revs`]）。第一档改由
/// [`svn_wc_db_stamps`] 承担。命令先留着，删除另起清理。
///
/// 若要再用：**与上次观测值比**，不要跟 `baselineRev` 比——交付之后根节点会长期停在旧
/// revision，那样每次都会判不等（spec §6.6.3 有实测）。
#[tauri::command(async)]
pub fn svn_root_revs(path: String) -> Result<Vec<RootRev>, GitError> {
    read_root_revs(&path)
}

/// 记一份失焦快照（日志 Task 0「计划的错误」）。前端在「最近一次校验为 InSync」之后
/// 窗口失焦时调用。只看索引与 HEAD，不扫工作区，不发 svn 命令。
///
/// 不是混合仓库时什么也不做：焦点事件不分仓库类型。没建过库的 SVN 工作副本更不能写，
/// `.git` 一出现，§6.1 就把它认成 `SvnSuspicious`。
#[tauri::command(async)]
pub fn svn_follow_mark(path: String) -> Result<(), GitError> {
    if detect_repo_kind(&path) != RepoKind::SvnHybrid {
        return Ok(());
    }
    // 同步进行中不写（2026-11-27 事故报告第 ① 条）：那时 HEAD 停在基线上、WIP 压在 stash 里，
    // 记下的不是用户的现场。不写只是沿用上一份快照或走「拿不准」，方向是保守的（`shouldMarkOnBlur`）。
    // 登记活到写完：查锁与读 HEAD、索引之间开始的同步会等它，不会把中间态记进去（独立 review 第 7 条）。
    //
    // 判不出锁的状态时也不写（第二轮独立 review 第 1 条）：`background_read` 只在确认有人持锁时拒绝，
    // 那是给只读检测的；这里**写**的快照会被跟进当成用户的现场，同步途中写下就可能盖掉更新的工作。
    // 所以登记之后再用保守的 `is_held` 看一次
    // 跳过时前端照样收到成功：记一条，日志里分得出「请求了」和「写了」（2026-11-30 使用报告方案 D）
    let skipped = |reason: &str| {
        crate::engine::perf::mark(
            "followMark.skipped",
            || serde_json::json!({ "reason": reason }),
        );
    };
    let Ok(_read) = svn_lock::background_read(&path) else {
        skipped("syncBusy");
        return Ok(());
    };
    if svn_lock::is_held(&path) {
        skipped("lockHeld");
        return Ok(());
    }
    write_mark(&path)
}

/// 各工作副本 `wc.db` 的 mtime + size（分析 §6.6），spec §6.6.3 的**第一档**。前端在打开仓库、
/// 文件变动、窗口拿到焦点时调用，**与上次观测值比**，变了才跑第二档校验；上次观测值由前端持有。
///
/// wc.db 没变时只有几次 `stat`，不发 svn 命令；变了时重新枚举工作副本（每个一次 `svn info` +
/// `svn status`，见 `wc_db_stamps_with`）。不是混合仓库时返回空列表。
#[tauri::command(async)]
pub fn svn_wc_db_stamps(path: String) -> Result<Vec<WcDbStamp>, GitError> {
    if detect_repo_kind(&path) != RepoKind::SvnHybrid {
        return Ok(Vec::new());
    }
    wc_db_stamps(&path)
}

/// 落后基线的本地分支（分析 §6.11.3）。不是混合仓库时返回空列表：`repo-changed` 不分仓库类型。
#[tauri::command(async)]
pub fn svn_branches_behind(path: String) -> Result<Vec<String>, GitError> {
    if detect_repo_kind(&path) != RepoKind::SvnHybrid {
        return Ok(Vec::new());
    }
    branches_behind(&path)
}

/// 「我的 SVN 用户名」：配置里的值与自动探测的结果，分开给（日志 D4）。探测可能跑一次
/// `svn auth`，只读用户名，不进日志。
#[tauri::command(async)]
pub fn svn_get_user(path: String) -> Result<SvnUserInfo, GitError> {
    svn_user_info(&path)
}

/// TortoiseSVN 钩子的状态与注册计划（C1h 计划 Task 6）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TsvnHooksStatus {
    pub supported: bool,
    pub health: HookHealth,
    /// 勾选「提交前拦截本地补丁」时将写入的全部条目（含 check_commit），前端按勾选过滤。
    pub planned: Vec<HookEntry>,
    pub conflicts: Vec<HookEntry>,
    /// 当前程序的路径：命令行里写的就是它。前端据此提示开发构建。
    pub exe: String,
}

/// 钩子要挂在混合仓库上，而且 `.git` 必须是目录：钩子往 `.git/mygitclient/` 写事件，
/// linked worktree（`.git` 是文件）永远写不进去（review 1 Declined 第 7 条）。
fn hooks_target(path: &str) -> Result<(String, std::path::PathBuf), GitError> {
    if detect_repo_kind(path) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，不能挂 TortoiseSVN 钩子。",
        ));
    }
    // 纵深防御：今天 `detect_repo_kind` 对 `.git` 是文件的目录已经不认混合仓库（测试
    // `hook_commands_refuse_a_linked_worktree_layout`），这里不依赖那条规则不变
    if !std::path::Path::new(path).join(".git").is_dir() {
        return Err(GitError::new(
            "tsvn_hooks_no_git_dir",
            "这个仓库的 .git 不是目录（linked worktree），钩子写不进事件。请在主工作区里注册。",
        ));
    }
    let exe = std::env::current_exe()
        .map_err(|e| GitError::new("tsvn_hooks_failed", format!("找不到当前程序的路径：{e}")))?;
    // 注册表里统一写反斜杠：TortoiseSVN 界面写进去的就是这个样子（日志 H1）
    Ok((path.replace('/', "\\"), exe))
}

#[tauri::command(async)]
pub fn tsvn_hooks_status(path: String) -> Result<TsvnHooksStatus, GitError> {
    let (repo, exe) = hooks_target(&path)?;
    let exe_text = exe.display().to_string();
    if !cfg!(windows) {
        return Ok(TsvnHooksStatus {
            supported: false,
            health: HookHealth::NotRegistered,
            planned: Vec::new(),
            conflicts: Vec::new(),
            exe: exe_text,
        });
    }
    let roots = registration_roots(&repo)?;
    let entries = parse_hooks(&read_hooks_value()?.unwrap_or_default());
    // 一个工作副本根都没有时，「有本仓库的条目」也不算健康（review 1 Minor 最后一条）
    let health = if roots.is_empty() {
        HookHealth::NotRegistered
    } else {
        judge_health(&entries, &roots, &exe, &repo)
    };
    let plan = plan_registration(&entries, &roots, &exe, &repo, true);
    Ok(TsvnHooksStatus {
        supported: true,
        health,
        planned: desired_entries(&roots, &exe, &repo, true),
        conflicts: plan.conflicts,
        exe: exe_text,
    })
}

/// 写 TortoiseSVN 的钩子设置。只追加 / 替换本仓库的 jkk 条目；有冲突、值认不出来、写的时候
/// 被别的程序改过，都不写。
#[tauri::command(async)]
pub fn tsvn_hooks_register(path: String, block_leaks: bool) -> Result<HookHealth, GitError> {
    let (repo, exe) = hooks_target(&path)?;
    let roots = registration_roots(&repo)?;
    if roots.is_empty() {
        return Err(GitError::new(
            "tsvn_hooks_no_wc",
            "没有找到要挂钩子的工作副本：请先检查白名单。",
        ));
    }
    let current = read_hooks_value()?;
    let new = registered_value(
        current.as_deref().unwrap_or(""),
        &roots,
        &exe,
        &repo,
        block_leaks,
    )?;
    write_hooks_value(current.as_deref(), Some(&new))?;
    Ok(judge_health(&parse_hooks(&new), &roots, &exe, &repo))
}

/// 删掉本仓库的 jkk 钩子。失效（exe 不在了）时也必须能删：不删的话 TortoiseSVN 每次提交
/// 都报钩子错误（review 1 第 5 条）。
#[tauri::command(async)]
pub fn tsvn_hooks_unregister(path: String) -> Result<(), GitError> {
    let (repo, _) = hooks_target(&path)?;
    let Some(current) = read_hooks_value()? else {
        return Ok(());
    };
    let new = try_unregistered_value(&current, &repo)?;
    if new.as_deref() == Some(current.as_str()) {
        return Ok(());
    }
    write_hooks_value(Some(&current), new.as_deref())
}

/// 写配置里的 `svnUser`，空串清除（日志 D4）。下一次跟进生效。
#[tauri::command(async)]
pub fn svn_set_user(path: String, user: String) -> Result<(), GitError> {
    set_svn_user(&path, &user)
}

/// 读**缓存里**的 SVN 历史，**不走网络**。
///
/// 打开仓库时先用它把图画出来（spec §10.2），随后由 [`svn_fetch_log`] 异步拉新的。
/// 缓存不存在或读坏了都返回空列表而不是报错——那只是「还没拉过」。
#[tauri::command(async)]
pub fn svn_read_log(path: String) -> Result<LogPage, GitError> {
    read_log(&path)
}

/// 拉取 SVN 历史并写回缓存。**走网络**，调用方不要 await。
///
/// `older == false` 是增量拉新；`true` 是往下翻一页。
///
/// # 翻页游标**不由前端传**
///
/// 曾经的签名是 `before_rev: Option<u64>`，前端传序列里最旧的那条 revision。
/// 那个序列含孤儿锚点、也混了多个 target，不代表任何一段连续覆盖，会让中间
/// 整段历史被永久跳过（详见 [`fetch_log`] 的文档）。游标改由后端按各 target
/// 自己的覆盖区间算，前端只说「再往下翻一页」。
#[tauri::command(async)]
pub fn svn_fetch_log(path: String, older: bool, limit: u32) -> Result<LogPage, GitError> {
    fetch_log(&path, older, limit)
}

/// 服务器侧清单核对：白名单内的代码文件有没有在本地漏收（§6.3.1 / NB-2）。
///
/// **走网络**（`svn ls -R`），在大工作副本上可能不便宜，调用方不要 await。
/// 三种结论都通过 `Ok` 返回；`NotChecked` 与 `Matched` 必须分开——把「没验成」
/// 当成「没漏收」，就是用修这个缺陷的代码把它重新造一遍。
#[tauri::command(async)]
pub fn svn_server_audit(path: String) -> Result<ServerAudit, GitError> {
    // 核对里要跑 `svn status` / `svn info`，同步进行中同样不跑，理由见 [`svn_sync_status`]；
    // 登记在 engine 里分段做，联网的 `svn ls -R` 那段不登记（`audit_server_set_at_baseline`）。
    // 前端的后台核对失败时保留上一次的结果，下一个 5 分钟再试
    audit_server_set_at_baseline(&path)
}

/// 上次同步留下的痕迹：`phase` 与 `opid`。`flow` 决定恢复入口走哪条分支
/// （spec §7.6：`publishing-baseline` 是两个流程共用的阶段名，父提交与返回
/// 入口却完全不同，不能套用）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnfinishedSync {
    pub flow: Flow,
    pub phase: Phase,
    pub opid: String,
    pub started_at: u64,
    /// `applying-stash` 是回退 / 放弃途中停下的（分支在更新前的位置），不是更新途中。
    /// 横幅据此换文案（PR #49 review #3）。
    pub rolling_back: bool,
    /// 交付停在 `committing` 时，横幅要告诉用户去 TortoiseSVN 的 log 里从哪个 revision
    /// 之后找、找哪条提交信息（Phase 3a 计划 B4）。其余 phase 也照发，前端按需用。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_start_rev: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<String>,
    /// 交付已经落地的 revision（D5 成功后才有）。提交之后停下的，横幅标题直接写
    /// 「交付已提交（rN）」——用户最先想知道的就是交上去没有（2026-10-14 E2E 反馈）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub committed_rev: Option<u64>,
    /// 发起这次同步的分支。中途 HEAD 会临时停在交付树或 `svn/base` 上，工具栏显示的不是它；
    /// 横幅要点名「把分支 X 接上去」（2026-10-14 E2E：用户以为工作分支变成了 svn/base）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_branch: Option<String>,
    /// 上次失败的原因（记录留着时才有），恢复框第一句话据此给下一步。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<crate::engine::svn_journal::LastError>,
    /// 更新 / 手动跟进的记录才有：工作区在不在服务器原版上、改动在哪（恢复框，2026-11-30 事故）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wip: Option<crate::engine::svn_sync_in::WipWhere>,
}

/// 同步状态。**`locked` 与 `unfinished` 是两件事，不能合并。**
///
/// `locked` 说的是「现在有人在跑」，`unfinished` 说的是「上次留下了记录」。
/// 两者的出口完全相反：前者要等，后者要用户决定继续还是放弃。合成一个布尔值
/// 会让界面在正常同步期间劝用户去「放弃」。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    pub locked: bool,
    pub holder: Option<LockHolder>,
    pub unfinished: Option<UnfinishedSync>,
}

/// 同步状态：现在有没有人在跑，以及上次有没有留下没收尾的 journal。
///
/// **纯读**，且**不拿锁**——它恰恰是用来观察锁的。这也是 spec §5.1
/// 「读操作不阻塞，但要能返回『同步进行中』状态供 UI 显示」那一条的落点。
///
/// ⚠️ `read` 返回 `Err`（journal 坏了）时**照常往上抛**，不在这里吞成 `None`。
/// 吞掉等于把用户 stash 的 OID 悄悄丢掉，而界面会显示「一切正常」——
/// 磁盘上工作区却已经被清空了。`tests/svn_journal.rs` 有一条测试守着这个语义。
#[tauri::command(async)]
pub fn svn_sync_state(path: String) -> Result<SyncState, GitError> {
    Ok(SyncState {
        locked: svn_lock::is_held(&path),
        holder: svn_lock::holder(&path),
        unfinished: svn_journal::read(&path)?.map(|j| UnfinishedSync {
            wip: matches!(j.flow, Flow::SyncIn | Flow::FollowManual)
                .then(|| crate::engine::svn_sync_in::wip_where(&path, &j)),
            last_error: j.last_error.clone(),
            flow: j.flow,
            phase: j.phase,
            opid: j.opid,
            started_at: j.started_at,
            rolling_back: j.rolling_back,
            expected_start_rev: j.expected_start_rev,
            commit_message: j.commit_message,
            committed_rev: j.committed_rev,
            orig_branch: j.orig_branch,
        }),
    })
}
