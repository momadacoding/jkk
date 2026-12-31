//! `sync_in` 的四个入口（spec §7、§13）与 `sync_out` 的四个入口（spec §8、Phase 3a）。
//!
//! # 参数名的 snake_case ↔ camelCase 转换没有编译期检查
//!
//! JS 侧是 `invoke('svn_sync_in', { path, expect })`，`expect` 里是
//! `{ origBranch, origHead, baselineOid, confirmedOutside }`；
//! `invoke('svn_sync_out', { path, expect })` 的 `expect` 是
//! `{ origBranch, origHead, baselineOid, deliverTree, changes, confirmedOutside, message }`。
//! `tests/svn_backend.rs` 钉着序列化形状；签名改动必须实跑一次 `pnpm tauri dev`
//! （`AGENTS.md` §7.3）。

use crate::commands::watch::WatchSuspension;
use crate::desktop::DesktopState;
use crate::engine::svn_changelist;
use crate::engine::svn_conflict::{list_conflicts, resolve_conflict, ResolveChoice, SvnConflict};
use crate::engine::svn_follow::{
    follow_auto_with_sync, follow_with_disk, follow_with_sync, manual_follow, resume_follow,
    AutoFollowOutcome, FollowOutcome, Followed,
};
use crate::engine::svn_group_commit::{
    group_candidates, preview_group_commit, resume_group_commit, run_group_commit, GroupCandidate,
    GroupCommitExpect, GroupCommitOutcome, GroupCommitPreview,
};
use crate::engine::svn_local_only_edit::{
    local_only_files, set_local_only, split_local_only, EditOutcome,
};
use crate::engine::svn_restore_local_only::{
    dismiss_pending_restores, pending_restores, restore_local_only, PendingRestore, RestoreOutcome,
};
use crate::engine::svn_sync_check::{preview_sync_in, SyncInPreview};
use crate::engine::svn_sync_in::{
    abort_sync, continue_sync, new_opid, remember_failure, run_sync_in, SyncInExpect, SyncInOutcome,
};
use crate::engine::svn_sync_out::{
    abort_sync_out, continue_sync_out, run_sync_out, SyncOutExpect, SyncOutOutcome,
};
use crate::engine::svn_sync_out_check::{preview_sync_out, SyncOutPreview};
use crate::error::GitError;
use tauri::{AppHandle, Emitter, State};

/// 预览：前置检查 1–6，**什么都不改**。确认框里的全部事实都来自这里。
#[tauri::command(async)]
pub fn svn_sync_in_preview(path: String) -> Result<SyncInPreview, GitError> {
    preview_sync_in(&path)
}

/// 执行一次更新。`expect` 是用户在确认框里看到的预览，锁内复核要与它一致。
#[tauri::command(async)]
pub fn svn_sync_in(
    handle: AppHandle,
    path: String,
    expect: SyncInExpect,
) -> Result<SyncInOutcome, GitError> {
    with_watch_suspended(&handle, &path, || {
        logged("更新", &path, || run_sync_in(&path, &expect))
    })
}

/// 从中断处接着走（冲突解决之后，或崩溃重开之后）。
#[tauri::command(async)]
pub fn svn_sync_continue(handle: AppHandle, path: String) -> Result<SyncInOutcome, GitError> {
    with_watch_suspended(&handle, &path, || {
        logged("继续", &path, || continue_sync(&path))
    })
}

/// 放弃这次更新，回到更新前的分支并放回未提交的改动。
#[tauri::command(async)]
pub fn svn_sync_abort(handle: AppHandle, path: String) -> Result<SyncInOutcome, GitError> {
    with_watch_suspended(&handle, &path, || {
        logged("放弃", &path, || abort_sync(&path))
    })
}

/// 更新的三个入口各记一条开始、一条结局：结局是用户在界面上看到的原话（2026-11-30 事故，
/// 当时只能从截图里抄回提示）。中间的阶段与判定由 `svn_journal::write`、`svn_sync_in` 自己记。
fn logged(
    what: &str,
    path: &str,
    f: impl FnOnce() -> Result<SyncInOutcome, GitError>,
) -> Result<SyncInOutcome, GitError> {
    log::info!(target: "sync_in", "{what} 开始：{path}");
    // 失败原因只记到这次操作的记录上（`remember_failure` 的说明）。读不出来按「没有」算
    let opid_before = crate::engine::svn_journal::read(path)
        .ok()
        .flatten()
        .map(|j| j.opid);
    let started = std::time::Instant::now();
    let r = f();
    let secs = started.elapsed().as_secs_f64();
    match &r {
        Ok(o) => log::info!(target: "sync_in", "{what} 结束（{secs:.1} s）：{o:?}"),
        Err(e) => {
            log::warn!(
                target: "sync_in",
                "{what} 失败（{secs:.1} s）：[{}] {}",
                e.code,
                e.message
            );
            remember_failure(path, e, opid_before.as_deref());
        }
    }
    r
}

/// 工作副本里的 SVN 冲突（设计 2026-11-28-update-conflict-resolve-in-jkk §3.1）。只读。
#[tauri::command(async)]
pub fn svn_update_conflicts(path: String) -> Result<Vec<SvnConflict>, GitError> {
    // 恢复框获焦就调这里；「继续」查别的 svn 进程前先等它跑完（`RecoveryRead`）
    let _reading = crate::engine::svn_sync_in::RecoveryRead::start();
    list_conflicts(&path)
}

/// 更新停住、恢复框开着期间，被别的程序改过的 git 管的文件（设计 2026-12-05 §5.5）。只读，不拿同步锁。
/// JS 侧：`invoke('svn_sync_stranded_edits', { path })`。
#[tauri::command(async)]
pub fn svn_sync_stranded_edits(path: String) -> Result<Vec<String>, GitError> {
    crate::engine::svn_sync_in::stranded_edits(&path)
}

/// 解决一个 git 不管的文件上的 SVN 冲突。JS 侧：`invoke('svn_resolve_conflict', { path, file, choice })`，
/// `choice` 是 `'mine' | 'theirs' | 'merged'`。
///
/// 挂起监听：`svn resolve` 拿着 wc.db 写锁改写、删除文件，期间被触发的刷新跑 `svn status` 会撞上锁。
#[tauri::command(async)]
pub fn svn_resolve_conflict(
    handle: AppHandle,
    path: String,
    file: String,
    choice: ResolveChoice,
) -> Result<(), GitError> {
    with_watch_suspended(&handle, &path, || resolve_conflict(&path, &file, choice))
}

/// 交付预览：前置检查与净变更清单，**什么都不改**（Phase 3a 计划 B1）。
#[tauri::command(async)]
pub fn svn_sync_out_preview(path: String) -> Result<SyncOutPreview, GitError> {
    preview_sync_out(&path)
}

/// 执行一次交付。`expect` 是用户在确认框里看到并同意的预览与提交信息。
#[tauri::command(async)]
pub fn svn_sync_out(
    handle: AppHandle,
    path: String,
    expect: SyncOutExpect,
) -> Result<SyncOutOutcome, GitError> {
    with_watch_suspended(&handle, &path, || run_sync_out(&path, &expect))
}

/// 从中断处接着走（D5 之前一律是清理，计划 B8）。
#[tauri::command(async)]
pub fn svn_sync_out_continue(handle: AppHandle, path: String) -> Result<SyncOutOutcome, GitError> {
    with_watch_suspended(&handle, &path, || continue_sync_out(&path))
}

/// 放弃这次交付（D5 之后是「停止收尾」，计划 B7）。
#[tauri::command(async)]
pub fn svn_sync_out_abort(handle: AppHandle, path: String) -> Result<SyncOutOutcome, GitError> {
    with_watch_suspended(&handle, &path, || abort_sync_out(&path))
}

/// 按组提交：`svn/base..HEAD` 的提交（从旧到新），前端按说明前缀分组。只读。
/// JS 侧：`invoke('svn_group_commit_candidates', { path })`。
#[tauri::command(async)]
pub fn svn_group_commit_candidates(path: String) -> Result<Vec<GroupCandidate>, GitError> {
    group_candidates(&path)
}

/// 按组提交的预检（设计 2026-12-17 §4.2）：算 T 与 F，列出拦住提交的原因。只读，会连服务器
/// （`svn status -u`）。JS 侧：`invoke('svn_group_commit_preview', { path, commits })`。
#[tauri::command(async)]
pub fn svn_group_commit_preview(
    path: String,
    commits: Vec<String>,
) -> Result<GroupCommitPreview, GitError> {
    preview_group_commit(&path, &commits)
}

/// 按组提交（设计 §4.3 G0–G5）。`expect` 是用户在确认框里看到并同意的预检结果与提交信息：
/// `{ commits, head, baselineOid, targetTree, files, message }`。
/// JS 侧：`invoke('svn_group_commit', { path, expect })`。成功后由前端发起一次跟进。
#[tauri::command(async)]
pub fn svn_group_commit(
    handle: AppHandle,
    path: String,
    expect: GroupCommitExpect,
) -> Result<GroupCommitOutcome, GitError> {
    with_watch_suspended(&handle, &path, || run_group_commit(&path, &expect))
}

/// 恢复一次中断的、或结果拿不准的按组提交（设计 §4.4）。
/// JS 侧：`invoke('svn_group_commit_continue', { path })`。
#[tauri::command(async)]
pub fn svn_group_commit_continue(
    handle: AppHandle,
    path: String,
) -> Result<GroupCommitOutcome, GitError> {
    with_watch_suspended(&handle, &path, || resume_group_commit(&path))
}

/// 按组提交「检查」区里设置 LuaJIT 的路径（计划 2026-12-20 PR2 Task 3）。先跑 `-v` 校验，成功返回版本行；
/// 空串清除并返回 null。照 `svn_set_user`：只改 `.git/mygitclient.json` 的一个键，不需要暂停文件监听。
/// JS 侧：`invoke('svn_set_luajit', { path, luajit })`。
#[tauri::command(async)]
pub fn svn_set_luajit(path: String, luajit: String) -> Result<Option<String>, GitError> {
    crate::engine::svn_config::set_luajit(&path, &luajit)
}

/// graph 右键菜单的「取消仅本地」/「标为仅本地」（使用报告 9.2）：改写当前分支上 `commit` 及之后的
/// commit，只改这一个的说明，树原样搬，工作区与索引不动。JS 侧：
/// `invoke('svn_set_local_only', { path, commit, on })`。
#[tauri::command(async)]
pub fn svn_set_local_only(
    handle: AppHandle,
    path: String,
    commit: String,
    on: bool,
) -> Result<EditOutcome, GitError> {
    with_watch_suspended(&handle, &path, || {
        set_local_only(&path, &new_opid(), &commit, on)
    })
}

/// 「把选中的文件拆成普通 commit」（使用报告 9.2）：`paths` 从 Local-Only commit 里拆出来，放在它前面
/// 成一个普通 commit。JS 侧：`invoke('svn_split_local_only', { path, commit, paths })`。
#[tauri::command(async)]
pub fn svn_split_local_only(
    handle: AppHandle,
    path: String,
    commit: String,
    paths: Vec<String>,
) -> Result<EditOutcome, GitError> {
    with_watch_suspended(&handle, &path, || {
        split_local_only(&path, &new_opid(), &commit, &paths)
    })
}

/// 拆分弹框里列的文件（只读）。JS 侧：`invoke('svn_local_only_files', { path, commit })`。
#[tauri::command(async)]
pub fn svn_local_only_files(path: String, commit: String) -> Result<Vec<String>, GitError> {
    local_only_files(&path, &commit)
}

/// 跟进报告里的「放回 Local-Only 补丁」（使用报告 9.1）。`paths` 是报告的 `restorable`；每条
/// 条件在锁内现场重验，不满足的跳过并说明原因。JS 侧：`invoke('svn_restore_local_only',
/// { path, paths })`。写磁盘之后要让「本地改动」刷新，所以不挂起 watcher。
#[tauri::command(async)]
pub fn svn_restore_local_only(
    path: String,
    paths: Vec<String>,
) -> Result<RestoreOutcome, GitError> {
    restore_local_only(&path, &new_opid(), &paths)
}

/// 「N 个文件缺 Local-Only 补丁」横幅的数据：跟进记下的待放回文件里，此刻现场重验能放回的。
/// 只读、不拿同步锁（跟着状态刷新跑，拿锁会让 watcher 再刷一轮）。JS 侧：
/// `invoke('svn_pending_restores', { path })`。
#[tauri::command(async)]
pub fn svn_pending_restores(path: String) -> Result<Vec<PendingRestore>, GitError> {
    pending_restores(&path)
}

/// 横幅上的「不放回」：从待放回清单删掉，不碰磁盘。JS 侧：
/// `invoke('svn_dismiss_pending_restores', { path, paths })`。
#[tauri::command(async)]
pub fn svn_dismiss_pending_restores(path: String, paths: Vec<String>) -> Result<(), GitError> {
    dismiss_pending_restores(&path, &new_opid(), &paths)
}

/// 跟进外部提交（分析 §6.5）：录新基线、对象层重放分支、发布。不发 SVN 写命令；发布完成后
/// 只把「我最后提交的」文件的 Local-Only 补丁放回磁盘（计划 2026-11-12-auto-restore-local-only），
/// 自动跟进同样如此。
///
/// 基线发布了时带回发布之后的判定（`sync`，2026-11-24 分析方案 4），前端据此写回横幅，不再调
/// `svn_sync_status`。
#[tauri::command(async)]
pub fn svn_follow(handle: AppHandle, path: String) -> Result<Followed<FollowOutcome>, GitError> {
    with_watch_suspended(&handle, &path, || {
        follow_with_sync(&path, &new_opid()).map(Followed::from)
    })
}

/// 冲突框里的「用磁盘上的内容跟进」（设计 2026-11-25-follow-resolve-with-disk）：冲突文件直接用
/// 磁盘上的内容，不写工作区。`files` 是冲突框里列过的文件，`base` 是冲突框对比用的新基线。JS 侧：
/// `invoke('svn_follow_with_disk', { path, files, base, sameAsSvn })`；`same_as_svn` 是冲突框里标成
/// 「磁盘上就是 SVN 的新版本」的文件。与 [`svn_follow`] 一样带回发布之后的判定。
#[tauri::command(async)]
pub fn svn_follow_with_disk(
    handle: AppHandle,
    path: String,
    files: Vec<String>,
    base: String,
    same_as_svn: Vec<String>,
) -> Result<Followed<FollowOutcome>, GitError> {
    with_watch_suspended(&handle, &path, || {
        follow_with_disk(&path, &new_opid(), &files, &base, &same_as_svn).map(Followed::from)
    })
}

/// 自动跟进（事故分析 6.12）：判定写回 ExternallyAdvanced 之后由前端发起。条件全部满足才发布，
/// 否则 `Skipped`、一个 ref 都不动。设置里关掉时直接 `Skipped`，不读工作副本。完成时带回判定，同上。
#[tauri::command(async)]
pub fn svn_follow_auto(
    handle: AppHandle,
    state: State<'_, DesktopState>,
    path: String,
) -> Result<Followed<AutoFollowOutcome>, GitError> {
    if !state.svn_auto_follow() {
        return Ok(Followed {
            outcome: AutoFollowOutcome::Skipped {
                code: AUTO_FOLLOW_OFF.to_string(),
                message: "设置里关掉了自动跟进。".to_string(),
                conflict: None,
            },
            sync: None,
        });
    }
    with_watch_suspended(&handle, &path, || {
        follow_auto_with_sync(&path, &new_opid()).map(Followed::from)
    })
}

/// 自动跟进关着。前端认这个 code：不挂原因，横幅照旧。
pub const AUTO_FOLLOW_OFF: &str = "svn_auto_follow_off";

/// 把崩溃留下的跟进走完，或回滚到一致状态再重新跟进（计划 Task 10）。
#[tauri::command(async)]
pub fn svn_follow_continue(handle: AppHandle, path: String) -> Result<FollowOutcome, GitError> {
    with_watch_suspended(&handle, &path, || resume_follow(&path))
}

/// 手动跟进（分析 §6.5）：跟进冲突时的兜底。会写磁盘，只由用户在界面上显式发起。
/// 结局与更新相同，冲突之后的继续 / 放弃走 `svn_sync_continue` / `svn_sync_abort`。
#[tauri::command(async)]
pub fn svn_follow_manual(handle: AppHandle, path: String) -> Result<SyncInOutcome, GitError> {
    with_watch_suspended(&handle, &path, || manual_follow(&path, &new_opid()))
}

/// 挂起 watcher 跑完一段同步，然后**无论成败**补发一次 `repo-changed`。
///
/// spec §5.2：挂起期间事件被丢弃而不是攒着，所以结束时必须主动告诉前端
/// 「仓库变了」，否则 update 带来的那一大批改动界面看不见。失败也要发：回退
/// 本身就动过分支和工作区。
///
/// 流程函数返回之后补挂 SVN changelist，约 10 秒后再核对一次（`svn_changelist` 模块头）。
/// 成败都做：失败的流程也可能已经动过磁盘再回退。没有记录时只是读一次文件。
fn with_watch_suspended<T>(
    handle: &AppHandle,
    path: &str,
    f: impl FnOnce() -> Result<T, GitError>,
) -> Result<T, GitError> {
    let r = {
        let _w = WatchSuspension::new(path);
        f()
    };
    if let Some(s) = svn_changelist::settle(path) {
        let repo = path.to_string();
        let handle = handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(svn_changelist::RECHECK_DELAY);
            // 补挂只写 `.svn/wc.db`，watcher 看不见；挂回了东西就告诉前端刷新一次
            let changed =
                svn_changelist::recheck(&repo, &s.opid).is_some_and(|r| !r.reattached.is_empty());
            if changed {
                let _ = handle.emit("repo-changed", &repo);
            }
        });
    }
    // 用户点的操作做完了：前端对文件事件限了频（`refreshPacer`），先叫它这一次不等
    let _ = handle.emit("repo-settled", path);
    let _ = handle.emit("repo-changed", path);
    r
}
