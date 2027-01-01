//! 跟进、从 SVN 更新、按组提交、继续、放弃、解决 SVN 冲突、重建基线：怎么执行，做完怎么说。
//!
//! 规则和文案在 `jkk_view::svn`，互斥、失败提示、重读走 `ops`。

use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use jkk_core::engine::app_settings;
use jkk_core::engine::external_launch::exit_event;
use jkk_core::engine::external_tools_config;
use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::merge_drivers::check_merge_drivers;
use jkk_core::engine::repo;
use jkk_core::engine::repo_watch::WatchSuspension;
use jkk_core::engine::svn_conflict::{
    list_conflicts, open_conflict_merge, resolve_conflict, ResolveChoice, SvnConflict,
};
use jkk_core::engine::svn_extend::{append_extensions, AppendReport};
use jkk_core::engine::svn_follow::{
    follow_auto_with_sync, follow_with_disk, follow_with_sync, manual_follow, resume_follow,
    AutoFollowOutcome, FollowOutcome, SyncAfterFollow,
};
use jkk_core::engine::svn_group_commit::{
    resume_group_commit, run_group_commit, GroupCommitExpect, GroupCommitOutcome,
};
use jkk_core::engine::svn_init::{migrate_eol, rebuild_or_recover_baseline, RebuildReport};
use jkk_core::engine::svn_journal::{self, Flow};
use jkk_core::engine::svn_local_only_edit::{
    local_only_files, set_local_only, split_local_only, EditOutcome,
};
use jkk_core::engine::svn_restore_local_only::{
    dismiss_pending_restores, restore_local_only, RestoreOutcome,
};
use jkk_core::engine::svn_sync::{check_sync, SyncStatus};
use jkk_core::engine::svn_sync_check::preview_sync_in;
use jkk_core::engine::svn_sync_in::{
    abort_sync, continue_sync, new_opid, remember_failure, run_sync_in, SyncInExpect, SyncInOutcome,
};
use jkk_core::engine::{svn_changelist, svn_lock};
use jkk_core::error::GitError;
use jkk_core::vcs::{self, RepoKind};
use jkk_view::changes::merge_tool::{exit_problem, tools_for, Job};
use jkk_view::refs::merge_risk::merge_risk;
use jkk_view::svn::auto::Scene;
use jkk_view::svn::baseline;
use jkk_view::svn::conflicts::{conflict_sheet, How, Resolve};
use jkk_view::svn::extensions;
use jkk_view::svn::follow::{self, DiskChoice, DISK_LABEL};
use jkk_view::svn::group_commit;
use jkk_view::svn::local_only;
use jkk_view::svn::sheet::Said;
use jkk_view::svn::update::{ask_abort, ask_continue, ask_manual, outcome};
use jkk_view::svn::{Action, Sync};

use crate::ops::Op;
use crate::pages::Page;
use crate::sheet_dialog::{self, Button};
use crate::svn_state::read_sync;
use crate::{ask, external, group_dialog, prefs_file, split_dialog, JkkWindow, Notice};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SvnOp {
    Follow,
    /// 冲突文件直接用磁盘上的内容
    FollowDisk(DiskChoice),
    FollowManual,
    Auto,
    /// `staged`：开始前暂存着的文件
    Update {
        staged: Vec<String>,
    },
    /// `opid` 是界面上看到的那一次
    Continue {
        opid: String,
        flow: Flow,
    },
    Abort {
        opid: String,
        flow: Flow,
    },
    /// 切到停在旧基线上的分支。用户已经看过风险
    Switch {
        branch: String,
        follow: bool,
    },
    Resolve {
        path: String,
        choice: ResolveChoice,
    },
    /// 框里看到并同意的样子。提交成了接着跟进
    GroupCommit(Box<GroupCommitExpect>),
    /// 给一个提交加上或取消「仅本地」
    MarkLocalOnly {
        /// 点的时候在哪条分支上。引擎改的是「现在的」分支，切走了就不做
        branch: String,
        commit: String,
        on: bool,
    },
    /// 从「仅本地」的提交里拆出这些文件
    SplitLocalOnly {
        branch: String,
        commit: String,
        files: Vec<String>,
    },
    /// 把这些文件的「仅本地」补丁写回磁盘
    RestorePatches(Vec<String>),
    /// 不放回：不再提醒，不动磁盘
    LeavePatches(Vec<String>),
    /// 重建基线。基线不见了时从零录一条
    Rebuild,
    /// 装上行尾规则，再重建
    MigrateEol,
    /// 纳入这些扩展名，接着跟进
    Extend(Vec<String>),
}

fn flow_name(flow: Flow) -> &'static str {
    match flow {
        Flow::Follow => "跟进",
        Flow::FollowManual => "手动跟进",
        Flow::GroupCommit => "按组提交",
        _ => "更新",
    }
}

impl SvnOp {
    pub fn what(&self) -> String {
        match self {
            SvnOp::Follow => "跟进 SVN".to_string(),
            SvnOp::FollowDisk(_) => DISK_LABEL.to_string(),
            SvnOp::FollowManual => "手动跟进".to_string(),
            SvnOp::Auto => "自动跟进 SVN".to_string(),
            SvnOp::Update { .. } => "从 SVN 更新".to_string(),
            SvnOp::Continue {
                flow: Flow::GroupCommit,
                ..
            } => "恢复按组提交".to_string(),
            SvnOp::Continue { flow, .. } => format!("继续{}", flow_name(*flow)),
            SvnOp::Abort { flow, .. } => format!("放弃{}", flow_name(*flow)),
            SvnOp::Switch { branch, follow } => {
                let then = if *follow { " 并手动跟进" } else { "" };
                format!("切换到 {branch}{then}")
            }
            SvnOp::Resolve { path, .. } => format!("解决 {path} 的 SVN 冲突"),
            SvnOp::GroupCommit(_) => "按组提交到 SVN".to_string(),
            SvnOp::MarkLocalOnly { on: true, .. } => "标为仅本地".to_string(),
            SvnOp::MarkLocalOnly { on: false, .. } => "取消仅本地".to_string(),
            SvnOp::SplitLocalOnly { .. } => "拆出部分文件".to_string(),
            SvnOp::RestorePatches(_) => "放回「仅本地」补丁".to_string(),
            SvnOp::LeavePatches(_) => "停止提醒「仅本地」补丁".to_string(),
            SvnOp::Rebuild => "重建基线".to_string(),
            SvnOp::MigrateEol => "重建基线以对齐行尾".to_string(),
            SvnOp::Extend(list) => format!("纳入 {}", list.join("、")),
        }
    }

    pub fn moves_head(&self) -> bool {
        // 自动跟进没人点，不该把图从用户正看的地方拉走。改标记的选中被改的那个，不是分支末端
        !matches!(
            self,
            SvnOp::Auto
                | SvnOp::Resolve { .. }
                | SvnOp::MarkLocalOnly { .. }
                | SvnOp::SplitLocalOnly { .. }
                | SvnOp::RestorePatches(_)
                | SvnOp::LeavePatches(_)
                | SvnOp::Rebuild
        )
    }

    /// 针对的是框里、横幅上看到的那一次。
    pub fn finishes(&self) -> bool {
        matches!(
            self,
            SvnOp::Continue { .. }
                | SvnOp::Abort { .. }
                | SvnOp::FollowDisk(_)
                | SvnOp::Auto
                | SvnOp::GroupCommit(_)
                // 点的是当时那条分支上的提交，切走之后再试会改到别的分支
                | SvnOp::MarkLocalOnly { .. }
                | SvnOp::SplitLocalOnly { .. }
                | SvnOp::RestorePatches(_)
                | SvnOp::LeavePatches(_)
        )
    }
}

#[derive(Debug, PartialEq)]
enum End {
    Follow(FollowOutcome),
    Auto(AutoFollowOutcome),
    SyncIn {
        outcome: SyncInOutcome,
        manual: bool,
        staged: Vec<String>,
    },
    /// `follow`：提交成了才有
    Group {
        outcome: GroupCommitOutcome,
        follow: Option<Result<FollowOutcome, String>>,
    },
    Edited(EditOutcome),
    Restored(RestoreOutcome),
    /// 这些不再提醒了
    Left(Vec<String>),
    Rebuilt(Box<RebuildReport>),
    Extended {
        report: Box<AppendReport>,
        follow: Result<FollowOutcome, String>,
    },
    /// 界面上看得出来，不用说
    Plain,
}

/// 做完之后的样子。
#[derive(Debug, PartialEq)]
pub struct SvnDone {
    end: End,
    /// 跟进顺带算出的结论，横幅不用等下一次核对
    status: Option<SyncStatus>,
    sync: Sync,
    /// 重新列过的 SVN 冲突；这次用不着列时为 None
    conflicts: Option<Vec<SvnConflict>>,
}

impl SvnDone {
    /// 没有自动跟进：什么都没动过。
    pub fn skipped(&self) -> bool {
        matches!(self.end, End::Auto(AutoFollowOutcome::Skipped { .. }))
    }

    /// 没走完时说为什么。「最近操作」里不能记成做完了。
    pub fn incomplete(&self) -> Option<String> {
        let not_followed = |o: &FollowOutcome| match o {
            FollowOutcome::Refused { message, .. } => Some(message.clone()),
            FollowOutcome::NeedsManual { .. } => Some("要手动跟进，分支没有动".to_string()),
            FollowOutcome::Done { .. } => None,
        };
        match &self.end {
            End::Follow(o) => not_followed(o),
            End::Group { outcome, follow } => {
                let title = group_commit::result(outcome).title;
                let why = match follow {
                    None => return Some(title),
                    Some(Ok(o)) => not_followed(o)?,
                    Some(Err(why)) => why.clone(),
                };
                Some(format!("{title}，但没有跟进：{why}"))
            }
            End::Extended { report, follow } => {
                let why = match follow {
                    Ok(o) => not_followed(o)?,
                    Err(why) => why.clone(),
                };
                let title = extensions::appended(report).title;
                Some(format!("{title}，但没有跟进：{why}"))
            }
            End::SyncIn {
                outcome: o, manual, ..
            } if matches!(self.sync, Sync::Unfinished(_)) => Some(outcome(o, *manual, &[]).title),
            End::Restored(o) if !o.skipped.is_empty() => Some(local_only::restored(o).title),
            _ => None,
        }
    }
}

/// 在后台线程调用。
pub fn run(repo: &str, op: &SvnOp) -> Result<SvnDone, GitError> {
    let before = svn_journal::read(repo).ok().flatten().map(|j| j.opid);
    let result = {
        // 途中 HEAD 停在基线上、改动压在 stash 里，那些变化不该引得界面重读
        let _quiet = WatchSuspension::new(repo);
        act(repo, op)
    };
    if let (Err(e), SvnOp::Update { .. } | SvnOp::Continue { .. } | SvnOp::Abort { .. }) =
        (&result, op)
    {
        // 重开之后横幅据此说上次卡在哪。停着的已经是另一次时，别记到它头上
        if e.code != OTHER_RUN {
            remember_failure(repo, e, before.as_deref());
        }
    }
    // TortoiseSVN 里的 changelist 会被 svn 摘掉，挂回去；它自己可能还要写一次，过一会儿再看
    if let Some(settled) = svn_changelist::settle(repo) {
        let repo = repo.to_string();
        std::thread::spawn(move || {
            std::thread::sleep(svn_changelist::RECHECK_DELAY);
            svn_changelist::recheck(&repo, &settled.opid);
        });
    }
    let (end, status) = result?;
    let listed = match (&end, op) {
        // 停在 git 冲突上时先把那边解决完
        (End::SyncIn { outcome, .. }, _) => !matches!(
            outcome,
            SyncInOutcome::RebaseConflict { .. }
                | SyncInOutcome::StashConflict { .. }
                | SyncInOutcome::StashBlocked { .. }
        ),
        (_, SvnOp::Resolve { .. }) => true,
        _ => false,
    };
    Ok(SvnDone {
        end,
        status,
        sync: read_sync(repo),
        conflicts: listed.then(|| list_conflicts(repo).ok()).flatten(),
    })
}

/// 确认框开着时可能在别处切走了，那条分支上往往也有这个提交。
fn still_on(path: &str, branch: &str) -> Result<(), GitError> {
    let now = repo::open(path)?.head;
    if now == branch {
        return Ok(());
    }
    Err(GitError::new(
        "branch_changed",
        format!("当前分支已经不是 {branch} 了（现在是 {now}），什么都没改"),
    ))
}

/// 移动基线之前拿住同步锁，做完才放。和正式版的 `hold_for_baseline_move` 一样。
///
/// 先看仓库类型：拿锁会替不存在的 `.git` 建目录。没收尾的记录查两次：
/// 拿锁之前查，免得去接管崩溃留下的锁；拿锁之后查，刚好有一次同步停在冲突上时会放开锁、留着记录。
pub fn hold_baseline(repo: &str) -> Result<svn_lock::SyncLock, GitError> {
    if vcs::detect_repo_kind(repo) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，没有基线可动",
        ));
    }
    let settled = || {
        if svn_journal::read(repo)?.is_none() {
            return Ok(());
        }
        Err(GitError::new(
            "sync_in_unfinished",
            "上一次 SVN 操作还没有收尾，基线正被它依赖着。先按顶部的横幅收尾，再来做这个",
        ))
    };
    settled()?;
    // 横幅靠这个前缀认出是在重建，不是同步
    let lock = svn_lock::acquire(repo, &format!("baseline-{}", new_opid()))?;
    settled()?;
    // 界面上的结论可能过时，拿着锁现场看。基线丢了时读不出结论，那时正要重建
    let status = check_sync(repo).ok();
    if let Some(why) = status.and_then(|s| baseline::rebuild_refused(&s.verdict)) {
        return Err(GitError::new("svn_pinned_reset", why));
    }
    Ok(lock)
}

const UNTOUCHED: &str = "分支、基线和暂存区都没有改动";

type Ended = Result<(End, Option<SyncStatus>), GitError>;

fn act(repo: &str, op: &SvnOp) -> Ended {
    let sync_in = |outcome, manual, staged: &[String]| {
        let staged = staged.to_vec();
        Ok((
            End::SyncIn {
                outcome,
                manual,
                staged,
            },
            None,
        ))
    };
    let followed = |(outcome, after): (FollowOutcome, Option<SyncAfterFollow>)| {
        Ok((End::Follow(outcome), after.map(|a| a.status)))
    };
    let grouped = |outcome| {
        // 分支上这一组的提交要换成 SVN 上的那次。没跟成也不能算没提交
        let follow = group_commit::should_follow(&outcome);
        let follow = follow.then(|| follow_with_sync(repo, &new_opid()));
        let (follow, after) = match follow {
            None => (None, None),
            Some(Ok((o, after))) => (Some(Ok(o)), after),
            Some(Err(e)) => (Some(Err(e.message)), None),
        };
        Ok((End::Group { outcome, follow }, after.map(|a| a.status)))
    };
    match op {
        SvnOp::Follow => followed(follow_with_sync(repo, &new_opid())?),
        SvnOp::FollowDisk(c) => followed(follow_with_disk(
            repo,
            &new_opid(),
            &c.files,
            &c.base,
            &c.same_as_svn,
        )?),
        SvnOp::FollowManual => sync_in(manual_follow(repo, &new_opid())?, true, &[]),
        SvnOp::Auto => {
            if let Some(message) = not_allowed(repo) {
                let skipped = AutoFollowOutcome::Skipped {
                    code: "merge_risk".to_string(),
                    message,
                    conflict: None,
                };
                return Ok((End::Auto(skipped), None));
            }
            let (outcome, after) = follow_auto_with_sync(repo, &new_opid())?;
            Ok((End::Auto(outcome), after.map(|a| a.status)))
        }
        SvnOp::Update { staged } => {
            let p = preview_sync_in(repo)?;
            let expect = SyncInExpect {
                orig_branch: p.orig_branch,
                orig_head: p.orig_head,
                baseline_oid: p.baseline_oid,
            };
            sync_in(run_sync_in(repo, &expect)?, false, staged)
        }
        SvnOp::Continue { opid, flow } => {
            still_the_same(repo, opid)?;
            if *flow == Flow::Follow {
                return Ok((End::Follow(resume_follow(repo)?), None));
            }
            if *flow == Flow::GroupCommit {
                return grouped(resume_group_commit(repo)?);
            }
            sync_in(continue_sync(repo)?, *flow == Flow::FollowManual, &[])
        }
        SvnOp::Abort { opid, flow } => {
            still_the_same(repo, opid)?;
            sync_in(abort_sync(repo)?, *flow == Flow::FollowManual, &[])
        }
        SvnOp::Switch { branch, follow } => {
            vcs::backend_for(repo)?.checkout(branch)?;
            if !follow {
                return Ok((End::Plain, None));
            }
            let outcome = manual_follow(repo, &new_opid()).map_err(|e| {
                GitError::new(
                    &e.code,
                    format!("已经切到 {branch}，手动跟进没有开始。{}", e.message),
                )
            })?;
            sync_in(outcome, true, &[])
        }
        SvnOp::Resolve { path, choice } => {
            resolve_conflict(repo, path, *choice)?;
            Ok((End::Plain, None))
        }
        SvnOp::GroupCommit(expect) => grouped(run_group_commit(repo, expect)?),
        SvnOp::MarkLocalOnly { branch, commit, on } => {
            still_on(repo, branch)?;
            let done = set_local_only(repo, &new_opid(), commit, *on)?;
            Ok((End::Edited(done), None))
        }
        SvnOp::SplitLocalOnly {
            branch,
            commit,
            files,
        } => {
            still_on(repo, branch)?;
            let done = split_local_only(repo, &new_opid(), commit, files)?;
            Ok((End::Edited(done), None))
        }
        SvnOp::RestorePatches(files) => {
            let done = restore_local_only(repo, &new_opid(), files)?;
            Ok((End::Restored(done), None))
        }
        SvnOp::LeavePatches(files) => {
            dismiss_pending_restores(repo, &new_opid(), files)?;
            Ok((End::Left(files.clone()), None))
        }
        SvnOp::Rebuild => {
            let _lock = hold_baseline(repo)?;
            let done = rebuild_or_recover_baseline(repo)?;
            Ok((End::Rebuilt(Box::new(done)), None))
        }
        SvnOp::MigrateEol => {
            let _lock = hold_baseline(repo)?;
            Ok((End::Rebuilt(Box::new(migrate_eol(repo)?)), None))
        }
        SvnOp::Extend(list) => {
            let lock = hold_baseline(repo)?;
            let report = Box::new(append_extensions(repo, list)?);
            // 跟进自己要拿锁
            drop(lock);
            // 没跟成也不能算没纳入：基线已经换了
            let (follow, after) = match follow_with_sync(repo, &new_opid()) {
                Ok((o, after)) => (Ok(o), after),
                Err(e) => (Err(e.message), None),
            };
            let status = after.map(|a| a.status);
            Ok((End::Extended { report, follow }, status))
        }
    }
}

const OTHER_RUN: &str = "svn_unfinished_changed";

/// 按钮点下去时，停着的可能已经是另一次。
fn still_the_same(repo: &str, opid: &str) -> Result<(), GitError> {
    if svn_journal::read(repo)?.is_some_and(|j| j.opid == opid) {
        return Ok(());
    }
    Err(GitError::new(
        OTHER_RUN,
        "停着的那一次已经在别处收尾或换掉了，什么都没做",
    ))
}

fn auto_follow_on() -> bool {
    prefs_file::settings().is_none_or(|p| app_settings::load_from(&p).svn_auto_follow)
}

/// 不能替用户自动跟进的原因，引擎不管的那一条。
fn not_allowed(repo: &str) -> Option<String> {
    let risk = merge_risk(&check_merge_drivers(repo))?;
    Some(format!(
        "{}{}点「跟进」会先请你确认。",
        risk.message,
        risk.warning.unwrap_or_default()
    ))
}

/// 做完要立刻弹出来的。
#[derive(Debug)]
pub enum Popup {
    /// 只有「知道了」
    Said(Said),
    Follow(follow::Conflict),
    Conflicts,
    /// 切到落后分支之前
    Behind(String),
}

/// 留着的结果最多几行，再多把图挤没了。
const MAX_ROWS: usize = 3;

impl JkkWindow {
    /// 自动跟进没做时，调用方不用重读仓库。
    pub fn svn_done(&mut self, done: SvnDone, cx: &mut Context<Self>) {
        let state = &mut self.svn_state;
        if !done.skipped() {
            state.take_result(done.sync, done.status);
            state.stopped = None;
            // 可能正是它挡着自动跟进
            state.auto.look_again();
        }
        if let Some(conflicts) = done.conflicts {
            state.conflicts = conflicts;
            if !state.conflicts.is_empty() {
                state.popup = Some(Popup::Conflicts);
            }
        }
        match done.end {
            End::Plain => {}
            End::Edited(o) => {
                if let Some(said) = local_only::edited(&o) {
                    self.say(said, false);
                }
                self.follow_head(o.commit, None, cx);
            }
            // 先从那一行里去掉：等下一次核对的几秒里还能点，再点一次只会说它不满足条件
            End::Restored(o) => {
                state.missing.retain(|p| !o.restored.contains(&p.path));
                self.say(local_only::restored(&o), true);
            }
            End::Left(files) => state.missing.retain(|p| !files.contains(&p.path)),
            End::Rebuilt(report) => {
                self.say(baseline::rebuilt(&report), true);
            }
            End::Extended { report, follow } => {
                let said = extensions::appended(&report);
                let moved = "基线和扩展名清单已经换成新的，只有分支还没跟上。处理好之后点顶部横幅里的「跟进」";
                self.said_then_followed(said, follow, moved, cx);
            }
            End::Follow(FollowOutcome::Done { report }) => {
                state.auto.done(Vec::new());
                // 从按组提交的框里点的：回到那个框，要看的留一行
                let back = self.group_again(None, cx);
                self.say(follow::report(&report, false), !back);
            }
            End::Follow(o) => self.not_followed(&o, UNTOUCHED, cx),
            End::Group { outcome, follow } => {
                state.group_over = true;
                if group_commit::should_follow(&outcome) {
                    self.fetch_own_commit(cx);
                }
                let said = group_commit::result(&outcome);
                match follow {
                    None => self.stopped_or_said(said, cx),
                    Some(follow) => self.said_then_followed(said, follow, UNTOUCHED, cx),
                }
            }
            End::Auto(AutoFollowOutcome::Done { report }) => {
                state.auto.done(report.held_back.clone());
                self.say(follow::report(&report, true), false);
                // 提交都换了编号，开着的框里的要重读
                self.group_again(None, cx);
            }
            End::Auto(AutoFollowOutcome::Skipped {
                code,
                message,
                conflict,
            }) => {
                if let Some(wait) = state.auto.skipped(&code, &message, conflict) {
                    state.auto_retry = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update(cx, |this, cx| {
                            this.svn_state.auto.retry();
                            this.check_svn(false, cx);
                        });
                    }));
                }
                state.renew_skip();
            }
            End::SyncIn {
                outcome: o,
                manual,
                staged,
            } => {
                self.stopped_or_said(outcome(&o, manual, &staged), cx);
            }
        }
        cx.notify();
    }

    /// 做完一件事又接着跟进：跟成了合成一条说，没跟成两件分开说。
    fn said_then_followed(
        &mut self,
        said: Said,
        follow: Result<FollowOutcome, String>,
        left: &str,
        cx: &mut Context<Self>,
    ) {
        match follow {
            Ok(FollowOutcome::Done { report }) => {
                self.svn_state.auto.done(Vec::new());
                let after = follow::report(&report, false);
                self.say(group_commit::with_follow(said, after), true);
            }
            Ok(o) => {
                self.say(said, true);
                self.not_followed(&o, left, cx);
            }
            Err(why) => {
                let text = format!("{}，但没有跟进：{why}", said.title);
                self.say(said, true);
                self.say_if_unseen(&text, cx);
                self.notice = Some(Notice::error(text));
            }
        }
    }

    fn stopped_or_said(&mut self, said: Said, cx: &mut Context<Self>) {
        if self.svn_state.unfinished() {
            self.say_if_unseen(&format!("{}：{}", said.title, said.summary), cx);
            self.svn_state.stopped = Some(said.clone());
            self.svn_state.popup = Some(Popup::Said(said));
        } else {
            self.say(said, true);
        }
    }

    /// `left`：没跟进时，仓库停在什么样子。
    fn not_followed(&mut self, o: &FollowOutcome, left: &str, cx: &mut Context<Self>) {
        let FollowOutcome::Refused { message, .. } = o else {
            self.svn_state.popup = follow::conflict(o).map(Popup::Follow);
            return;
        };
        let text = format!("没有跟进：{message}\n{left}");
        if self.svn_state.group_over || !self.group_again(Some(text.clone()), cx) {
            self.notice = Some(Notice::error(text));
        }
    }

    /// 按组提交的框开着时，让它重读。`error`：刚才没做成的原因。返回 false：没有开着的。
    pub fn group_again(&mut self, error: Option<String>, cx: &mut Context<Self>) -> bool {
        let Some(group) = self.svn_state.group.as_ref().and_then(WeakEntity::upgrade) else {
            return false;
        };
        group.update(cx, |g, cx| g.again(error, cx));
        true
    }

    /// 别的操作结束了：开着的框里没能检查的，再查一次。
    pub fn retry_group_check(&mut self, cx: &mut Context<Self>) {
        let group = self.svn_state.group.as_ref().and_then(WeakEntity::upgrade);
        if let Some(group) = group {
            group.update(cx, |g, cx| g.retry(cx));
        }
    }

    /// 有别的操作在跑：分支可能停在半路，这时读到的、查到的都不作数。
    pub fn must_wait(&self, then: &str, cx: &App) -> Option<String> {
        let what = self.doing();
        if what.is_none() && !self.checking && !self.local.read(cx).busy() {
            return None;
        }
        let what = what.unwrap_or_else(|| "上一次操作还没完成".to_string());
        Some(format!("{what} 等它结束再{then}"))
    }

    /// 按组提交的框要做的事。返回没能开始的原因。
    pub fn start_for_group(
        &mut self,
        opened: u64,
        op: SvnOp,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.opened != opened {
            return Err("窗口里已经换了仓库".to_string());
        }
        if let Some(why) = self.must_wait("按组提交", cx) {
            return Err(why);
        }
        self.start(Op::Svn(op), cx);
        Ok(())
    }

    /// 拆分的框点了确定。返回没能开始的原因，框据此留着。
    pub fn start_split(
        &mut self,
        opened: u64,
        op: SvnOp,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.opened != opened {
            return Err("窗口里已经换了仓库".to_string());
        }
        if let Some(why) = self.must_wait("拆", cx) {
            return Err(why);
        }
        self.start(Op::Svn(op), cx);
        Ok(())
    }

    /// 现在的分支。不在分支上就说一声：没有分支可改。
    pub fn branch_to_edit(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let head = self.sidebar.read(cx).head();
        if head.is_none() {
            self.notice = Some(Notice::passing("现在不在任何分支上，先切到要改的分支"));
            cx.notify();
        }
        head
    }

    /// 读出这个提交改过的文件，让用户选哪些上服务器。
    pub fn ask_split(&mut self, commit: &CommitNode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        let Some(branch) = self.branch_to_edit(cx) else {
            return;
        };
        let (id, which, opened) = (commit.id.clone(), local_only::which(commit), self.opened);
        let asked = id.clone();
        let work = cx
            .background_executor()
            .spawn(async move { local_only_files(&repo, &asked) });
        cx.spawn_in(window, async move |this, cx| {
            let files = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.opened != opened || !this.may_ask("拆出部分文件", window, cx) {
                    return;
                }
                let why = match files {
                    Ok(files) if files.len() > 1 => {
                        return split_dialog::open((opened, branch, id), &which, files, window, cx);
                    }
                    Ok(files) => local_only::split_problem(files.len(), 0)
                        .unwrap_or_default()
                        .to_string(),
                    Err(e) => format!("读不出这个提交改过的文件：{}", e.message),
                };
                this.notice = Some(Notice::error(why));
                cx.notify();
            });
        })
        .detach();
    }

    /// 打开按组提交的框。`group`：先选哪一组。
    pub fn open_group_commit(
        &mut self,
        group: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.repo_path() else { return };
        // 双击的第二下
        if self.checking {
            return;
        }
        // 工具栏上的按钮这时点不动，右键菜单里的点得动
        if let Some(why) = self.must_wait("按组提交", cx) {
            self.notice = Some(Notice::error(why));
            cx.notify();
            return;
        }
        self.checking = true;
        cx.notify();
        let opened = self.opened;
        let repo = path.clone();
        // 检查要在后台合并一次，会调用 merge driver
        let work = cx
            .background_executor()
            .spawn(async move { merge_risk(&check_merge_drivers(&path)) });
        cx.spawn_in(window, async move |this, cx| {
            let risk = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.opened != opened {
                    return;
                }
                this.checking = false;
                cx.notify();
                if !this.may_ask("按组提交", window, cx) {
                    return;
                }
                let show = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    let (repo, group) = (repo.clone(), group.clone());
                    let dialog = group_dialog::open(repo, opened, group, window, cx);
                    this.svn_state.group = Some(dialog);
                    this.svn_state.group_over = false;
                };
                let Some(risk) = risk else {
                    return show(this, window, cx);
                };
                let this = cx.weak_entity();
                ask::confirm(risk, true, window, cx, move |window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.opened == opened {
                            show(this, window, cx);
                        }
                    });
                });
            });
        })
        .detach();
    }

    /// 留一行结果。`popup`：要用户留意的，直接把详情也打开。
    fn say(&mut self, said: Said, popup: bool) {
        let state = &mut self.svn_state;
        if popup && said.attention && state.popup.is_none() {
            state.popup = Some(Popup::Said(said.clone()));
        }
        // 没什么要看的，被新的结果换掉；要留意的留到用户自己关
        state.said.retain(|s| s.attention);
        state.said.push(said);
        if state.said.len() > MAX_ROWS {
            state.said.remove(0);
        }
    }

    /// 引擎因为 SVN 冲突没做成：列出来。
    pub fn list_svn_conflicts(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        let (opened, window) = (self.opened, self.handle);
        let work = cx.background_executor().spawn(async move {
            // 正在同步时不读：样子是半成品
            let _read = svn_lock::background_read(&repo)?;
            list_conflicts(&repo)
        });
        cx.spawn(async move |this, cx| {
            let Ok(conflicts) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.opened != opened {
                    return;
                }
                let any = !conflicts.is_empty();
                this.svn_state.conflicts = conflicts;
                if open && any {
                    this.svn_state.popup = Some(Popup::Conflicts);
                }
                cx.notify();
            });
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| this.open_svn_popup(window, cx))
            });
        })
        .detach();
    }

    pub fn open_svn_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 提交完了，或者有别的要用户看：按组提交的框让开
        if std::mem::take(&mut self.svn_state.group_over) || self.svn_state.popup.is_some() {
            let group = self.svn_state.group.take().and_then(|g| g.upgrade());
            if let Some(group) = group {
                group.update(cx, |g, cx| g.close(window, cx));
            }
        }
        let Some(popup) = self.svn_state.popup.take() else {
            return;
        };
        // 切走了，或开着别的框：不盖上去。横幅和结果行还在，从那里再打开
        if !self.shown || window.has_active_dialog(cx) {
            match popup {
                Popup::Behind(branch) => {
                    let text =
                        format!("没有切换到 {branch}：它落后于 SVN 基线，要先选怎么切。请再切一次");
                    self.notice = Some(Notice::error(text));
                }
                Popup::Follow(_) => {
                    let text = "跟进遇到冲突，要你来判断。请再点一次「跟进」";
                    self.notice = Some(Notice::error(text));
                }
                Popup::Said(_) | Popup::Conflicts => {}
            }
            cx.notify();
            return;
        }
        match popup {
            Popup::Said(said) => self.show_said(&said, window, cx),
            Popup::Conflicts => self.show_svn_conflicts(window, cx),
            Popup::Behind(branch) => {
                let switch = |follow| {
                    let branch = branch.clone();
                    move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                        let branch = branch.clone();
                        let op = Op::Svn(SvnOp::Switch { branch, follow });
                        if follow {
                            this.start_merge(op, window, cx);
                        } else {
                            this.start(op, cx);
                        }
                    }
                };
                let buttons = vec![
                    Button::risky("svn-only-switch", "仍要切换，不跟进", switch(false)),
                    Button::primary("svn-switch-follow", "切换并手动跟进", switch(true)),
                ];
                sheet_dialog::open(
                    self,
                    follow::behind_sheet(&branch),
                    "取消",
                    buttons,
                    window,
                    cx,
                );
            }
            Popup::Follow(conflict) => {
                let can_use_disk = conflict.disk.is_some();
                let manual = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    let op = Op::Svn(SvnOp::FollowManual);
                    if can_use_disk {
                        // 框里讲的是另一条路，会写工作区这件事还没说过
                        this.ask_merge(ask_manual(), op, window, cx);
                    } else {
                        this.start_merge(op, window, cx);
                    }
                };
                let buttons = match conflict.disk {
                    None => vec![Button::primary("svn-manual", "手动跟进", manual)],
                    Some(choice) => vec![
                        Button::plain("svn-manual", "手动跟进", manual),
                        Button::primary("svn-disk", DISK_LABEL, move |this, _, cx| {
                            let op = Op::Svn(SvnOp::FollowDisk(choice.clone()));
                            this.start(op, cx);
                        }),
                    ],
                };
                sheet_dialog::open(self, conflict.sheet, "取消", buttons, window, cx);
            }
        }
    }

    pub fn show_said(&self, said: &Said, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sheet) = said.sheet.clone() {
            sheet_dialog::open(self, sheet, "知道了", Vec::new(), window, cx);
        }
    }

    pub fn show_svn_conflicts(&self, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = conflict_sheet(&self.svn_state.conflicts);
        sheet_dialog::open(self, sheet, "关闭", Vec::new(), window, cx);
    }

    /// 冲突列表里点了一个办法。
    pub fn resolve_svn(&mut self, r: Resolve, window: &mut Window, cx: &mut Context<Self>) {
        let How::Choose(choice) = r.how else {
            return self.merge_svn(r.conflict.path, cx);
        };
        let op = Op::Svn(SvnOp::Resolve {
            path: r.conflict.path.clone(),
            choice,
        });
        match r.ask() {
            Some(confirm) => self.ask_first(confirm, op, window, cx),
            None => self.start(op, cx),
        }
    }

    /// 用外部工具合并。退出后不替用户标记：看过结果再点「标记已解决」。
    fn merge_svn(&mut self, file: String, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        let opened = self.opened;
        let exit = Arc::new(external::Exit::default());
        let work = cx.background_executor().spawn({
            let (file, exit) = (file.clone(), exit.clone());
            async move { launch_merge(&repo, &file, exit) }
        });
        cx.spawn(async move |this, cx| {
            let problem = match work.await {
                Ok(()) => exit_problem(&exit.wait().await),
                Err(e) => Some(e.message),
            };
            let _ = this.update(cx, |this, cx| {
                if this.opened != opened {
                    return;
                }
                if let Some(problem) = problem {
                    this.notice = Some(Notice::error(format!("合并 {file}：{problem}")));
                }
                this.list_svn_conflicts(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 横幅上的按钮。
    pub fn on_svn(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let journal = match &self.svn_state.facts.sync {
            Sync::Unfinished(j) => Some(j.clone()),
            _ => None,
        };
        match (action, journal) {
            (Action::Follow, _) => self.start_merge(Op::Svn(SvnOp::Follow), window, cx),
            (Action::OpenConflicts, _) => {
                self.go_to(Page::Changes, cx);
                self.local
                    .update(cx, |local, cx| local.open_first_conflict(cx));
            }
            (Action::Continue, Some(j)) => {
                let op = Op::Svn(SvnOp::Continue {
                    opid: j.opid.clone(),
                    flow: j.flow,
                });
                match ask_continue(&j) {
                    Some(confirm) => self.ask_merge(confirm, op, window, cx),
                    None => self.start_merge(op, window, cx),
                }
            }
            (Action::Abort, Some(j)) => {
                let op = Op::Svn(SvnOp::Abort {
                    opid: j.opid.clone(),
                    flow: j.flow,
                });
                self.ask_first(ask_abort(&j), op, window, cx);
            }
            (Action::Check, _) => self.start_check(window, cx),
            (Action::Rebuild, _) => {
                let ask = baseline::ask_rebuild(self.svn_state.facts.baseline_missing);
                self.ask_first(ask, Op::Svn(SvnOp::Rebuild), window, cx);
            }
            (Action::MigrateEol, _) => {
                let op = Op::Svn(SvnOp::MigrateEol);
                self.ask_first(baseline::ask_migrate(), op, window, cx);
            }
            (Action::Continue | Action::Abort, None) => {}
        }
    }

    pub fn update_from_svn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let staged = self.local.read(cx).staged_edits();
        self.start_merge(Op::Svn(SvnOp::Update { staged }), window, cx);
    }

    /// 现在这个样子该自动跟进就开始。返回 true：该做，但正忙，过一会儿再看。
    pub fn auto_follow(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &mut self.svn_state;
        let Some(scene) = state.scene().filter(|_| state.facts.sync == Sync::Idle) else {
            return false;
        };
        if !self.shown || self.checking || self.local.read(cx).busy() || self.doing().is_some() {
            return self.shown;
        }
        // 关着时不算试过：打开之后就该做
        if !auto_follow_on() {
            return false;
        }
        let go = self.svn_state.auto.begin(&scene);
        self.svn_state.renew_skip();
        if go {
            self.start(Op::Svn(SvnOp::Auto), cx);
        }
        false
    }
}

/// 在后台线程调用。
fn launch_merge(repo: &str, file: &str, exit: Arc<external::Exit>) -> Result<(), GitError> {
    let path = external::config_path()?;
    let cfg = external_tools_config::load_from(&path)?;
    let (first, others) = tools_for(&cfg, file, Job::Merge);
    let tool = first.or(others.first().copied()).cloned().ok_or_else(|| {
        GitError::new(
            "external_tool_unsupported",
            "没有配置能合并的外部工具，到「设置」里加一个",
        )
    })?;
    let (worktree, name) = (repo.to_string(), file.to_string());
    open_conflict_merge(repo, &cfg, &path, &tool.id.clone(), file, move |report| {
        exit.put(exit_event(&worktree, &name, &tool, report));
    })
}

impl crate::svn_state::SvnState {
    pub fn scene(&self) -> Option<Scene> {
        Scene::of(self.head.as_deref(), self.facts.status.as_ref()?)
    }

    pub fn renew_skip(&mut self) {
        let scene = self.scene();
        self.facts.skip = scene.and_then(|s| self.auto.skip_for(&s).cloned());
    }
}
