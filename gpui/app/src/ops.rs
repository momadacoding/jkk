//! 对分支、tag、提交动手：后台执行，做完让图、改动、侧边栏都重读，结果用提示条说。

use gpui_kit::*;
use jkk_core::engine::git_remote::{self, was_ended};
use jkk_core::engine::operation::{self, AbortPlan, ContinueOutcome};
use jkk_core::engine::{
    commit_ops, git_read, remote, remote_branch, repo, stash, upstream, worktree_ops,
};
use jkk_core::error::GitError;
use jkk_core::vcs;
use jkk_view::changes::sync::same_repo;
use jkk_view::svn::conflicts::is_conflict_code;

use crate::checkout::{self, Target};
use crate::pages::Page;
use crate::svn_flow::{self, Popup, SvnDone, SvnOp};
use crate::text::short_hash;
use crate::{JkkWindow, Load, Notice};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Checkout(Target),
    /// `start` 是 ref 全名或完整提交号；None 是当前 HEAD
    NewBranch {
        name: String,
        start: Option<String>,
    },
    RenameBranch {
        old: String,
        new: String,
    },
    NewTag {
        name: String,
        hash: String,
    },
    PushTag(String),
    /// 如 `origin/x`
    DeleteRemote(String),
    CherryPick(String),
    Revert(String),
    SavePatch {
        hash: String,
        out: String,
    },
    Fetch {
        all: bool,
    },
    Pull {
        rebase: bool,
    },
    /// `branch` 是点的时候的当前分支
    Push {
        branch: String,
        force: bool,
    },
    StashPush {
        untracked: bool,
    },
    StashApply(StashRef),
    StashPop(StashRef),
    StashDrop(StashRef),
    /// 删掉的放回去
    StashRestore(StashRef),
    /// 在 `.worktrees/` 下新建，连同一条同名分支，从当前 HEAD 开
    NewWorktree(String),
    /// 停在半路的操作接着做。值是界面上看到的 `repo::state`
    Continue(&'static str),
    /// 放弃停在半路的操作，会丢的都在框里写过
    Abort(AbortPlan),
    /// 跟进、从 SVN 更新这一组
    Svn(SvnOp),
}

/// 用户点的那一条 stash。序号会变，认提交号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashRef {
    pub hash: String,
    pub label: String,
    /// 没有截短的说明
    pub message: String,
}

impl Op {
    /// 做的是什么，前面加「正在」「没有」都通。
    pub fn what(&self) -> String {
        match self {
            Op::Checkout(target) => format!("切换到 {}", target.name()),
            Op::NewBranch { name, .. } => format!("新建分支 {name}"),
            Op::RenameBranch { old, new } => format!("把 {old} 改名为 {new}"),
            Op::NewTag { name, .. } => format!("新建 tag {name}"),
            Op::PushTag(name) => format!("推送 tag {name}"),
            Op::DeleteRemote(name) => format!("删除远程分支 {name}"),
            Op::CherryPick(hash) => format!("完成 Cherry Pick {}", short_hash(hash)),
            Op::Revert(hash) => format!("完成 Revert {}", short_hash(hash)),
            Op::SavePatch { out, .. } => format!("保存补丁 {out}"),
            Op::Fetch { all: false } => "取回远程的新提交".to_string(),
            Op::Fetch { all: true } => "取回所有远程和 tag".to_string(),
            Op::Pull { rebase: false } => "拉取上游的新提交".to_string(),
            Op::Pull { rebase: true } => "用 rebase 拉取上游的新提交".to_string(),
            Op::Push { branch, force } => {
                format!("{}推送 {branch}", if *force { "强制" } else { "" })
            }
            Op::StashPush { .. } => "收起改动".to_string(),
            Op::StashApply(s) => format!("应用 stash「{}」", s.label),
            Op::StashPop(s) => format!("弹出 stash「{}」", s.label),
            Op::StashDrop(s) => format!("删除 stash「{}」", s.label),
            Op::NewWorktree(name) => format!("新建 worktree {name}"),
            Op::Continue(state) => format!("继续 {}", state.trim_end_matches("-sequence")),
            Op::Abort(plan) => format!("放弃 {}", plan.state.trim_end_matches("-sequence")),
            Op::Svn(op) => op.what(),
            // 放不回去时，只有靠提交号还能手工找回
            Op::StashRestore(s) => format!("恢复 stash「{}」（{}）", s.label, s.hash),
        }
    }

    /// 界面上看不出来做没做完的，做完说一声。
    fn done(&self) -> Option<String> {
        match self {
            Op::PushTag(_)
            | Op::DeleteRemote(_)
            | Op::SavePatch { .. }
            | Op::Fetch { .. }
            | Op::Push { .. }
            | Op::StashApply(_)
            | Op::NewWorktree(_) => Some(format!("已{}", self.what())),
            // 图和侧边栏自己会变。多一条提示反而把图往下推一行
            _ => None,
        }
    }

    /// 工具栏上连远程的三个：一次只做一个，能停。
    pub fn is_sync(&self) -> bool {
        matches!(self, Op::Fetch { .. } | Op::Pull { .. } | Op::Push { .. })
    }

    /// 要和暂存、提交抢 git 的锁。连远程的可能跑几分钟，又不碰工作区，不该挡住暂存。
    /// Pull 会改工作区，照样要占。
    fn exclusive(&self) -> bool {
        !matches!(
            self,
            Op::PushTag(_)
                | Op::DeleteRemote(_)
                | Op::SavePatch { .. }
                | Op::Fetch { .. }
                | Op::Push { .. }
                // 签出一个大仓库要一阵，动的又是别的目录
                | Op::NewWorktree(_)
        )
    }

    /// `other` 正在做，这一件不能同时开始。要占写锁的另外由锁来挡。
    fn waits_for(&self, other: &Op) -> bool {
        self == other
            || (self.is_sync() && other.is_sync())
            // rebase 途中 HEAD 是中间的提交，这时建的分支会从那里开出去
            || (matches!(self, Op::NewWorktree(_)) && other.moves_head())
    }

    /// 作用在执行那一刻的当前分支上，切走了就会落到别处。
    fn uses_head(&self) -> bool {
        matches!(
            self,
            Op::NewBranch { start: None, .. }
                | Op::NewWorktree(_)
                | Op::CherryPick(_)
                | Op::Revert(_)
                | Op::Pull { .. }
        )
    }

    /// 针对的是正停着的那一次。等到能做时停着的可能已经是另一次，不能留着再试。
    fn finishes(&self) -> bool {
        match self {
            Op::Continue(_) | Op::Abort(_) => true,
            Op::Svn(op) => op.finishes(),
            _ => false,
        }
    }

    /// 没人点，自己开始的。
    fn is_auto(&self) -> bool {
        matches!(self, Op::Svn(SvnOp::Auto))
    }

    fn moves_head(&self) -> bool {
        if let Op::Svn(op) = self {
            return op.moves_head();
        }
        matches!(
            self,
            Op::Checkout(_)
                | Op::CherryPick(_)
                | Op::Revert(_)
                | Op::Pull { .. }
                | Op::Continue(_)
                | Op::Abort(_)
        )
    }
}

/// 正在做的一件事。
pub struct Running {
    seq: u64,
    path: String,
    op: Op,
    /// 点过「停止」了
    stopping: bool,
}

/// 留着让人按的一件事：撤销删除，或再试一次没做成的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub op: Op,
    /// 试过没成。撤销在头一次按之前是 false
    failed: bool,
}

/// 能撤销的最多留几条，再多把图挤没了。
const MAX_UNDO: usize = 3;

impl Offer {
    fn undoes(&self) -> bool {
        matches!(self.op, Op::StashRestore(_))
    }

    /// `head` 是现在的当前分支。等的时候可能切走了，会跟着变的要写明落在哪。
    pub fn text(&self, head: Option<&str>) -> String {
        let what = self.op.what();
        match &self.op {
            Op::StashRestore(s) if !self.failed => format!("已删除 stash「{}」", s.label),
            Op::StashRestore(_) => format!("还没有{what}"),
            op if op.uses_head() => {
                let place = head.unwrap_or("游离 HEAD");
                format!("上一次操作还没完成，没有{what}。再试会用在当前的 {place} 上")
            }
            _ => format!("上一次操作还没完成，没有{what}"),
        }
    }

    pub fn label(&self) -> &'static str {
        if self.undoes() && !self.failed {
            "撤销"
        } else {
            "再试一次"
        }
    }
}

/// 加一条。没做成的只留最近一条；能撤销的留最近几条，两种互不挤掉。
fn add_offer(offers: &mut Vec<Offer>, new: Offer) {
    offers.retain(|o| o.op != new.op && (o.undoes() || new.undoes()));
    offers.push(new);
    let undo = offers.iter().filter(|o| o.undoes()).count();
    if undo > MAX_UNDO {
        if let Some(oldest) = offers.iter().position(Offer::undoes) {
            offers.remove(oldest);
        }
    }
}

/// 做完之后的样子。
#[derive(Debug, Default, PartialEq)]
pub struct Done {
    /// HEAD 的提交；读不到时为空，操作本身已经成功
    pub head: String,
    /// 接着做下一个提交时又撞上了几个冲突
    pub next_conflicts: usize,
    pub svn: Option<Box<SvnDone>>,
}

/// 在后台线程调用。
pub fn run(path: &str, op: &Op) -> Result<Done, GitError> {
    let mut next_conflicts = 0;
    let mut svn = None;
    match op {
        Op::Checkout(target) => checkout::run(path, target)?,
        Op::NewBranch { name, start } => {
            vcs::backend_for(path)?.create_branch(name, start.as_deref())?;
        }
        Op::RenameBranch { old, new } => vcs::backend_for(path)?.rename_branch(old, new)?,
        Op::NewTag { name, hash } => commit_ops::create_tag(path, name, hash)?,
        Op::PushTag(name) => remote::push_tag(path, name)?,
        Op::DeleteRemote(name) => remote_branch::delete_remote_ref(path, name)?,
        Op::CherryPick(hash) => {
            let before = repo::state(path)?;
            commit_ops::cherry_pick(path, hash).map_err(|e| stopped_halfway(path, before, e))?;
        }
        Op::Revert(hash) => {
            let before = repo::state(path)?;
            commit_ops::revert(path, hash).map_err(|e| stopped_halfway(path, before, e))?;
        }
        Op::SavePatch { hash, out } => commit_ops::save_patch(path, hash, out)?,
        Op::Fetch { all } => remote::fetch(path, *all)?,
        Op::Pull { rebase } => {
            let before = repo::state(path)?;
            remote::pull(path, *rebase)
                .map_err(|e| stopped_halfway(path, before, e))
                .map_err(|e| if *rebase { e } else { diverged(path, e) })?;
        }
        Op::Push { branch, force } => {
            // 引擎推的是「现在的」分支。确认框开着时在别处切走了，就会强推另一条
            let now = repo::open(path)?.head;
            if now != *branch {
                return Err(GitError::new(
                    "branch_changed",
                    format!("当前分支已经不是它了（现在是 {now}），什么都没推"),
                ));
            }
            if *force {
                remote::check_force_push_target(path, branch)?;
            }
            remote::push(path, *force)?;
        }
        Op::StashPush { untracked } => {
            let newest = |path| stash::list(path).map(|l| l.first().map(|s| s.hash.clone()));
            let before = newest(path)?;
            vcs::backend_for(path)?.stash_push(None, *untracked)?;
            // 没东西可收时 git 也返回成功
            if newest(path)? == before {
                return Err(GitError::new(
                    "nothing_to_stash",
                    if *untracked {
                        "没有可以收起的改动"
                    } else {
                        "已跟踪的文件都没有改动。新增文件要用不带 Ctrl 的 Stash 收"
                    },
                ));
            }
        }
        Op::StashApply(s) => {
            let before = git_read::unmerged_paths(path)?;
            vcs::backend_for(path)?
                .stash_apply(stash_index(path, s)?)
                .map_err(|e| stash_conflict(path, &before, e))?;
        }
        Op::StashPop(s) => {
            let before = git_read::unmerged_paths(path)?;
            vcs::backend_for(path)?
                .stash_pop(stash_index(path, s)?)
                .map_err(|e| stash_conflict(path, &before, e))?;
        }
        Op::StashDrop(s) => {
            vcs::backend_for(path)?.stash_drop(stash_index(path, s)?, &s.hash)?;
        }
        // 写明建分支：不写的话，恰好有同名分支时 git 会直接检出那一条
        Op::NewWorktree(name) => worktree_ops::create_worktree(path, name, Some(name))?,
        Op::StashRestore(s) => vcs::backend_for(path)?.stash_store(&s.hash, &s.message)?,
        Op::Continue(state) => {
            let outcome = operation::continue_operation(path, state).map_err(explain_svn)?;
            if let ContinueOutcome::Stopped { conflicts } = outcome {
                next_conflicts = conflicts;
            }
        }
        Op::Abort(plan) => operation::abort_planned(path, plan).map_err(explain_svn)?,
        Op::Svn(op) => svn = Some(Box::new(svn_flow::run(path, op)?)),
    }
    Ok(Done {
        head: repo::open(path).map(|r| r.head_hash).unwrap_or_default(),
        next_conflicts,
        svn,
    })
}

/// SVN 的更新、跟进、按组提交或交付没收尾时，别的写操作都被引擎拦下。
pub fn explain_svn(e: GitError) -> GitError {
    if e.code != "svn_sync_unfinished" {
        return e;
    }
    GitError::new(&e.code, "上次 SVN 操作还没有收尾，先按顶部横幅里说的处理")
}

/// 那一条现在排第几。git 只认序号，而界面上的列表可能是旧的。
fn stash_index(path: &str, wanted: &StashRef) -> Result<usize, GitError> {
    stash::list(path)?
        .iter()
        .find(|s| s.hash == wanted.hash)
        .map(|s| s.index)
        .ok_or_else(|| {
            GitError::new(
                "stash_changed",
                "它已经不在列表里了，可能刚在别处用掉或删掉",
            )
        })
}

/// 应用 stash 撞上冲突时，git 把说明打在 stdout 上，错误里是空的。
fn stash_conflict(path: &str, before: &[String], e: GitError) -> GitError {
    let clean = |paths: &[String]| paths.is_empty();
    if !clean(before) || !git_read::unmerged_paths(path).is_ok_and(|p| !clean(&p)) {
        return e;
    }
    GitError::new(
        &e.code,
        format!(
            "有冲突。改动已经写进工作区，解决冲突再暂存；这条 stash 还留着，用完要自己删。\n{}",
            e.message
        ),
    )
}

/// 两边各有新提交、git 又不肯自己选怎么合并时，它什么都没做就退出，只叫人去敲命令。
///
/// 认 git 的原话：两边各有新提交时，断网、工作区有改动也会失败，叫人去 rebase 是误导。
/// git 说别的语言时认不出来，只是少一句提示。
fn diverged(path: &str, e: GitError) -> GitError {
    let undecided = e.message.contains("Not possible to fast-forward")
        || e.message.contains("Need to specify how to reconcile");
    match upstream::read(path) {
        Ok(up) if undecided && up.ahead > 0 && up.behind > 0 => GitError::new(
            &e.code,
            format!(
                "本地和 {} 各有新提交，没法直接接上。可以 Ctrl+点击 Pull，用 rebase 接上。\n{}",
                up.upstream.unwrap_or_default(),
                e.message
            ),
        ),
        _ => e,
    }
}

/// 仓库因为这次操作停在了半路。
const HALFWAY: &str = "stopped_halfway";

/// 去掉 git 的 `hint:`：占满半屏，教的是命令行里怎么收尾，这些横幅上都有按钮。
fn without_hints(message: &str) -> String {
    let lines = message.lines().filter(|l| !l.starts_with("hint:"));
    lines.collect::<Vec<_>>().join("\n")
}

/// 有冲突时 git 停在半路，要说清仓库现在的样子。
///
/// `before` 是动手前的状态。原来就停着的不归这次管：叫人去 Abort 会丢掉上一次解好的冲突。
fn stopped_halfway(path: &str, before: &str, e: GitError) -> GitError {
    let now = repo::state(path).unwrap_or("normal");
    if before != "normal" || now == "normal" {
        return e;
    }
    // rebase 不是提交一下就能收尾的；被停下的命令做到哪一步说不准
    if now == "rebase" || was_ended(&e) {
        // 被停下的保留原来的 code，后面靠它认出「中途被结束」
        let code = if was_ended(&e) { &e.code } else { HALFWAY };
        return GitError::new(
            code,
            format!(
                "仓库停在半路。有冲突就先解决、暂存，再点上方横幅里的「继续」；不要了就点「放弃」。\n{}",
                without_hints(&e.message)
            ),
        );
    }
    // 改动已经在当前分支上、或提交被 hook 拦下，也会停住
    let todo = if git_read::unmerged_paths(path).is_ok_and(|p| p.is_empty()) {
        "没有冲突，原因见下面 git 的说明。现在提交就算完成，改动已经在当前分支上时会多一个空提交"
    } else {
        "多半是有冲突。点上方横幅打开冲突文件，解决、暂存之后提交就算完成"
    };
    GitError::new(
        HALFWAY,
        format!(
            "仓库停在半路，{todo}；不要了就点横幅里的「放弃」。\n{}",
            without_hints(&e.message)
        ),
    )
}

impl JkkWindow {
    pub fn start(&mut self, op: Op, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        cx.notify();
        let again = self.running_here().any(|r| op.waits_for(&r.op));
        let ticket = if op.exclusive() && !again {
            self.local
                .update(cx, |local, cx| local.begin_outside_write(cx))
        } else {
            None
        };
        if again || (op.exclusive() && ticket.is_none()) {
            if op.is_auto() {
                // 没人在等它：过一会儿核对时再看
                self.svn_state.auto.retry();
                return;
            }
            if op.finishes() {
                let text = format!("上一次操作还没完成，没有{}。请再点一次", op.what());
                self.notice = Some(Notice::passing(text));
                return;
            }
            // 带着这次要做的事：填好的名字、确认过的框不用再来一遍
            add_offer(&mut self.offers, Offer { op, failed: true });
            return;
        }
        if !op.is_auto() {
            self.notice = None;
            self.offers.retain(|o| o.op != op);
            self.follow = None;
        }
        // 现在就记下：命令返回之前，监听可能已经让图重读过了
        let before = match &self.load {
            Load::Loaded(model) => model.head_commit.clone(),
            _ => None,
        };
        self.op_seq += 1;
        let seq = self.op_seq;
        self.running.push(Running {
            seq,
            path: path.clone(),
            op: op.clone(),
            stopping: false,
        });
        let (repo, asked) = (path.clone(), op.clone());
        let work = cx
            .background_executor()
            .spawn(async move { run(&path, &asked) });
        let window = self.handle;
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                cx.notify();
                // 换走又换回来的，结果照样是这个仓库的
                let here = this.repo_path().is_some_and(|p| same_repo(&p, &repo));
                this.running.retain(|r| r.seq != seq);
                if let Some(ticket) = ticket {
                    let ok = result.is_ok();
                    this.local
                        .update(cx, |local, cx| local.end_outside_write(ticket, ok, cx));
                }
                // 没有自动跟进时什么都没动过，不用记进「最近操作」
                let skipped = matches!(&result, Ok(Done { svn: Some(d), .. }) if d.skipped());
                if here {
                    // 失败也重读：git 可能停在半路。没自动跟进的也要：
                    // 准备的那几秒不听文件变化，别处刚提交的会漏掉
                    this.reread(cx);
                    this.retry_group_check(cx);
                }
                if let (true, Err(e), Op::Checkout(target)) = (here, &result, &op) {
                    if e.code == checkout::BEHIND {
                        this.svn_state.popup = Some(Popup::Behind(target.name()));
                        return;
                    }
                }
                let incomplete = match &result {
                    Ok(Done { svn: Some(d), .. }) => d.incomplete(),
                    _ => None,
                };
                let failed = result.as_ref().err().map(|e| e.message.as_str());
                let failed = failed.or(incomplete.as_deref());
                if !skipped {
                    this.activity.add(&repo, op.what().to_string(), failed);
                }
                match result {
                    Ok(Done {
                        head,
                        next_conflicts,
                        svn,
                    }) if here => {
                        if !op.is_auto() {
                            this.drop_passing_notice(cx);
                        }
                        if let Some(done) = svn {
                            this.svn_done(*done, cx);
                        }
                        let moved = before.as_deref() != Some(head.as_str());
                        if let Some(done) = op.done() {
                            this.notice = Some(Notice::done(done));
                        }
                        if op.is_sync() {
                            this.load_prs(repo.clone(), cx);
                        }
                        match &op {
                            // 横幅可能看着没变：解决了一个，又来一个
                            Op::Continue(_) if next_conflicts > 0 => {
                                this.notice = Some(Notice::done(format!(
                                    "上一个提交已经处理好，下一个提交又有 {next_conflicts} 个文件有冲突"
                                )));
                            }
                            Op::Pull { .. } if !moved => {
                                this.notice = Some(Notice::done("上游没有新提交"));
                            }
                            Op::StashDrop(s) => {
                                let undo = Op::StashRestore(s.clone());
                                let offer = Offer {
                                    op: undo,
                                    failed: false,
                                };
                                add_offer(&mut this.offers, offer);
                            }
                            _ => {}
                        }
                        // 正停在当前提交上：自动跟进换掉了它，跟过去
                        let was_on_head = before.is_some() && this.selected == before;
                        if (op.moves_head() || (op.is_auto() && was_on_head)) && moved {
                            let key = match &op {
                                Op::Checkout(target) => target.key(),
                                _ => None,
                            };
                            this.follow_head(head, key, cx);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        // 已经换到别的仓库：失败仍然要说，不然没人知道
                        let place = if here {
                            String::new()
                        } else {
                            format!("{repo} ")
                        };
                        if here && is_conflict_code(&e.code) {
                            this.list_svn_conflicts(true, cx);
                        }
                        let what = op.what();
                        // 被结束的可能已经做成了，不能说没有
                        let how = if was_ended(&e) {
                            format!("{what}，中途被结束")
                        } else {
                            format!("没有{what}")
                        };
                        let why = e.message.trim_end();
                        this.say_if_unseen(&format!("{how}：{why}"), cx);
                        // 从按组提交的框里点的：在框里说，窗口上的提示被它挡着
                        let from_group =
                            matches!(op, Op::Svn(SvnOp::GroupCommit(_) | SvnOp::Follow));
                        let told = here
                            && from_group
                            && this.group_again(Some(format!("{how}：{why}")), cx);
                        // 有冲突时框会让给冲突清单，窗口上也要有一句
                        if !told || is_conflict_code(&e.code) {
                            this.notice = Some(Notice {
                                halfway: here && e.code == HALFWAY,
                                ..Notice::error(format!("{place}{how}：{why}"))
                            });
                        }
                        if here && matches!(op, Op::StashRestore(_)) {
                            add_offer(&mut this.offers, Offer { op, failed: true });
                        }
                    }
                }
            });
            // 弹框要用窗口，等上面的都落定了再弹
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| this.open_svn_popup(window, cx))
            });
        })
        .detach();
    }

    /// 自己正在动 SVN：横幅不用再说「有一次同步在进行」。
    pub fn on_svn_now(&self) -> bool {
        self.running_here().any(|r| matches!(r.op, Op::Svn(_)))
    }

    /// 正在做换行符迁移。
    pub fn half_way(&self) -> Option<String> {
        let mut running = self.running_here();
        let op = running.find(|r| matches!(r.op, Op::Svn(SvnOp::MigrateEol | SvnOp::Extend(_))))?;
        Some(format!("正在{}…", op.op.what()))
    }

    /// 工具栏上那句「正在…」。
    pub fn doing(&self) -> Option<String> {
        let running = self.running_here().last()?;
        Some(format!("正在{}…", running.op.what()))
    }

    #[cfg(test)]
    pub fn pretend_running(&mut self, on: bool) {
        self.running.clear();
        if on {
            self.pretend(Op::Svn(SvnOp::Follow));
        }
    }

    #[cfg(test)]
    pub fn pretend(&mut self, op: Op) {
        if let Some(path) = self.repo_path() {
            self.running.push(Running {
                seq: 0,
                path,
                op,
                stopping: false,
            });
        }
    }

    /// 这个仓库里正在做的。
    fn running_here(&self) -> impl Iterator<Item = &Running> {
        let path = self.repo_path();
        self.running
            .iter()
            .filter(move |r| path.as_ref().is_some_and(|p| same_repo(p, &r.path)))
    }

    /// 正在连远程的那一件点过「停止」没有；没有在连远程时为 None。
    pub fn syncing(&self) -> Option<bool> {
        self.running_here()
            .find(|r| r.op.is_sync())
            .map(|r| r.stopping)
    }

    pub fn stop_sync(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        let sync = self
            .running
            .iter_mut()
            .find(|r| r.op.is_sync() && same_repo(&r.path, &path));
        if let Some(r) = sync {
            // 引擎按发起时的原样路径登记。停到 0 个是点得太早，还没登记：留着让人再点
            r.stopping = git_remote::cancel(&r.path) > 0;
        }
        cx.notify();
    }

    /// HEAD 移动之后让图跟过去。正在看工作区的改动时不打断。
    pub fn follow_head(&mut self, head: String, key: Option<String>, cx: &mut Context<Self>) {
        if self.page == Page::Changes {
            return;
        }
        self.sidebar.update(cx, |sidebar, cx| match key {
            Some(key) => sidebar.light(key, cx),
            None => sidebar.unlight(cx),
        });
        if !self.reveal(&head, cx) {
            // 新来的提交，旧图里没有：等图读回来再跟
            self.follow = Some(head);
        }
    }
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;
