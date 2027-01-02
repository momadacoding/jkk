//! SVN 混合仓库的状态：顶部横幅说什么、提交前要不要提醒。
//! 移植自 `src/engine/svnSync.ts`、`svnJournal.ts`、`svnCommitGuard.ts`、`syncRecovery.ts`，
//! 每条规则的来历写在那边。没收尾的交付让用户到正式版里处理。

pub mod audit;
pub mod auto;
pub mod baseline;
pub mod conflicts;
pub mod extensions;
pub mod file_log;
#[cfg(test)]
mod flow_tests;
pub mod follow;
pub mod group_commit;
pub mod health;
pub mod hooks;
pub mod local_only;
pub mod setup;
pub mod sheet;
pub mod update;

use std::collections::HashSet;

use jkk_core::engine::svn_conflict::SvnConflict;
use jkk_core::engine::svn_journal::{Flow, Journal, Phase};
use jkk_core::engine::svn_lock::{describe_age, LockHolder};
use jkk_core::engine::svn_mismatch::BaselineMismatch;
use jkk_core::engine::svn_sync::{ExternalChange, SyncStatus, SyncVerdict};
use jkk_core::engine::svn_sync_in::WipWhere;

use crate::changes::confirm::Confirm;

use audit::{Held, Lost};

/// 同步锁，和上次没收尾的记录。
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Sync {
    #[default]
    Idle,
    /// 有人正在同步。持有者可能还读不到
    Running(Option<LockHolder>),
    Unfinished(Box<Journal>),
    /// 记录读不出来。不能当成没有：仓库可能正停在半路
    Unreadable(String),
}

/// 读回来的事实。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Facts {
    pub sync: Sync,
    /// 基线和工作副本对不对得上。还没有结论时为 None
    pub status: Option<SyncStatus>,
    /// `svn/base` 不在了
    pub baseline_missing: bool,
    /// 基线是在旧的行尾设置下录的
    pub old_eol: bool,
    /// 核对失败，而且手上没有更早的结论
    pub problem: Option<String>,
    /// 更新停在半路、工作区是服务器原版时才有
    pub stranded: Option<Stranded>,
    /// 没有自动跟进的原因
    pub skip: Option<auto::Skip>,
    /// jkk 说改了、SVN 说没改的文件。基线可能记错了
    pub mismatch: Option<BaselineMismatch>,
    /// 服务器上有、本地没有的文件。没有，或者还没问到时为 None
    pub lost: Option<Lost>,
}

/// 工作区停在服务器原版上：用户看不到自己的改动，会以为丢了。
#[derive(Debug, Clone, PartialEq)]
pub struct Stranded {
    pub wip: WipWhere,
    /// 卡住更新的冲突；读不出来时为 None
    pub conflicts: Option<Vec<SvnConflict>>,
    /// 停住之后被别的程序改了的文件
    pub edited: Vec<String>,
}

/// 横幅上的按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Follow,
    /// 停在半路的那一次接着做
    Continue,
    Abort,
    /// 打开「本地改动」里的第一个冲突文件
    OpenConflicts,
    /// 拿基线和服务器核对
    Check,
    Rebuild,
    /// 对齐行尾，也是一次重建
    MigrateEol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// 只告知，不用动手
    Quiet,
    Warn,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub tone: Tone,
    pub title: String,
    /// 该做什么。始终看得见
    pub todo: String,
    /// 展开才看的说明
    pub detail: String,
    pub files: Vec<String>,
    /// 给用户照抄的命令
    pub command: Option<String>,
    /// 头一个是主要的
    pub actions: Vec<(Action, String)>,
    /// 说明一开始就展开着
    pub open: bool,
}

impl Banner {
    fn new(tone: Tone, title: impl Into<String>, todo: &str, detail: impl Into<String>) -> Self {
        Banner {
            tone,
            title: title.into(),
            todo: todo.to_string(),
            detail: detail.into(),
            files: Vec::new(),
            command: None,
            actions: Vec::new(),
            open: false,
        }
    }

    fn with(mut self, action: Action, label: &str) -> Self {
        self.actions.push((action, label.to_string()));
        self
    }
}

/// 这一版不做「交付」（改成了按组提交），停在半路的只可能是旧版留下的，也只有旧版会收尾。
const FINISH: &str = "用 0.12.0 版打开这个仓库，点顶部横幅上的按钮收尾";
/// 步骤名对不上，说明记录是另一版写的，通常更新。
const NEWER: &str = "换成写下这条记录的那一版 jkk，打开这个仓库收尾";
const REBUILD: &str = "点「重建基线」重新录一条";

/// 同时有几种情况时只说最要紧的一条：停在半路时，其余判断都是拿半成品比出来的。
pub fn banner(facts: &Facts, now: u64) -> Option<Banner> {
    match &facts.sync {
        Sync::Idle => {}
        Sync::Running(holder) => return Some(running(holder.as_ref(), now)),
        Sync::Unfinished(journal) => {
            return Some(match &facts.stranded {
                Some(s) => stranded(journal, s),
                None => unfinished(journal),
            })
        }
        Sync::Unreadable(why) => {
            return Some(Banner::new(
                Tone::Danger,
                "读不出上次同步的记录",
                "先不要动 stash 和分支，也不要删掉那份记录",
                format!("判断不了上次同步有没有正常结束。{why}"),
            ))
        }
    }
    // 有结论说明基线读得到，标记只是还没清
    if facts.baseline_missing && facts.status.is_none() {
        return Some(Banner::new(
            Tone::Danger,
            "基线分支 svn/base 不见了",
            REBUILD,
            "更新、跟进和提交到 SVN 都以它为参照，现在都做不了。重建会按工作副本现在所在的版本、照服务器上的内容重新录一条，接在你当前分支历史里最近的那条基线之后。工作目录里的文件和你的分支都不动。",
        )
        .with(Action::Rebuild, "重建基线…"));
    }
    if baseline::eol_comes_first(facts) {
        return Some(Banner::new(
            Tone::Danger,
            "基线是在旧的行尾设置下录的",
            REBUILD,
            "基线里记的内容与磁盘上的字节对不上，文件会在被编辑或更新之后一个一个地无故显示成「已修改」。重建一次就能对齐，工作目录里的文件不会动。",
        )
        .with(Action::MigrateEol, "重建基线…"));
    }
    if let Some(m) = &facts.mismatch {
        if baseline::mismatch_applies(facts) {
            return Some(baseline::mismatch_banner(m));
        }
    }
    match (&facts.status, &facts.problem) {
        (Some(status), _) => {
            let held = audit::held(facts);
            // 没有新内容，只是本地缺文件：那一行提醒已经说了
            if held == Some(Held::All) {
                return None;
            }
            let status = if held.is_some() {
                &audit::without_missing(facts, status)
            } else {
                status
            };
            let mut b = out_of_step(status, facts.skip.as_ref())?;
            if held.is_some() {
                b.todo = "先把缺的文件更新回来，才能跟进".to_string();
                b.actions.clear();
            }
            Some(b)
        }
        (None, Some(why)) => Some(Banner::new(
            Tone::Quiet,
            "没能核对 SVN 状态",
            "切走再切回这个窗口会重试",
            format!("在核对成功之前，SVN 上有新内容时这里不会提醒。{why}"),
        )),
        (None, None) => None,
    }
}

fn running(holder: Option<&LockHolder>, now: u64) -> Banner {
    let who = match holder {
        Some(h) => format!(
            "持有者是进程 {}，{}。",
            h.pid,
            describe_age(h.started_at, now)
        ),
        None => "还读不到持有它的进程信息（它可能刚刚开始）。".to_string(),
    };
    let refused = "暂存、提交、切换分支等写操作会被拒绝，查看状态和 diff 不受影响。";
    // 用户没点过「更新」，说成同步的话会以为是残留、把正在跑的重建拦腰杀掉
    if holder.is_some_and(|h| h.opid.starts_with("baseline-")) {
        return Banner::new(
            Tone::Warn,
            "正在重建基线",
            "等它完成，这期间不要关掉正在重建的那个应用",
            format!("{who}完成之前{refused}"),
        );
    }
    Banner::new(
        Tone::Warn,
        "这个工作副本正在进行一次同步",
        "等它结束，这条提示会自己消失",
        format!("{who}同步期间{refused}"),
    )
}

fn unfinished(j: &Journal) -> Banner {
    let detail = match j.flow {
        Flow::SyncOut => return delivery(j),
        Flow::SyncIn | Flow::FollowManual => stopped_update(j),
        Flow::Follow => (j.phase == Phase::FollowPublishing).then(|| {
            "跟进发布到一半就中断了。磁盘上的文件一个都没动，暂存区的旧内容也钉着，找得回来。基线和分支可能只移动了一部分，所以暂存区可能暂时不可用，或者看起来不对。在收尾之前请不要手工删 index.lock 或移动分支指针。".to_string()
        }),
        Flow::GroupCommit => match j.phase {
            Phase::GroupWriting => Some("正在把这一组的内容写到磁盘上，还没提交到 SVN。别的组的改动都在分支上，丢不了；点「恢复」把磁盘写回原样。".to_string()),
            Phase::GroupCommitting => Some("提交已经发出，但不知道有没有到服务器。点「恢复」会去服务器上查：交上去了就补完收尾，没交上去就把磁盘写回原样。".to_string()),
            Phase::GroupRestoring => Some("提交已经到了 SVN，或者还没查清有没有到；别的组的改动还没全部写回磁盘。点「恢复」会先查清，再把它们写回去。".to_string()),
            _ => None,
        }
        .map(|d| format!("{d}恢复之前请不要改这些文件，也不要用 TortoiseSVN 提交或更新它们：磁盘上可能正是只有这一组改动的版本。")),
    };
    let what = match j.flow {
        Flow::SyncIn | Flow::SyncOut => "更新",
        Flow::Follow => "跟进",
        Flow::FollowManual => "手动跟进",
        Flow::GroupCommit => "按组提交",
    };
    let title = format!("上次{what}没有正常结束");
    let Some(detail) = detail else {
        return Banner::new(Tone::Danger, title, NEWER, unknown_phase(j));
    };
    match j.flow {
        Flow::Follow => Banner::new(Tone::Danger, title, "点「继续」把它走完", detail)
            .with(Action::Continue, "继续"),
        Flow::SyncIn | Flow::FollowManual => {
            let todo = match j.phase {
                Phase::Rebase => "解决冲突并暂存，再点「我已解决，继续」",
                Phase::ApplyingStash => "处理好冲突或同名文件，再点「我已处理，继续」",
                Phase::Start => "什么都没动过，清掉记录就行",
                _ => "点「继续」接着走，或者放弃",
            };
            let detail = format!("{detail}继续和放弃都不会丢掉你的提交和未提交的改动。");
            let mut b = finishing(Banner::new(Tone::Danger, title, todo, detail), j);
            if matches!(j.phase, Phase::Rebase | Phase::ApplyingStash) {
                b = b.with(Action::OpenConflicts, "看冲突文件");
            }
            b
        }
        Flow::GroupCommit => Banner::new(Tone::Danger, title, "点「恢复」，先别动这些文件", detail)
            .with(Action::Continue, "恢复"),
        Flow::SyncOut => Banner::new(Tone::Danger, title, FINISH, detail),
    }
}

fn finishing(mut b: Banner, j: &Journal) -> Banner {
    let (go, stop) = update::buttons(j);
    if let Some(go) = go {
        b = b.with(Action::Continue, go);
    }
    if let Some(stop) = stop {
        b = b.with(Action::Abort, stop);
    }
    b
}

/// 更新没走完，工作区停在服务器原版上。先说改动没丢，再说怎么走完。
fn stranded(j: &Journal, s: &Stranded) -> Banner {
    let code = j.last_error.as_ref().map(|e| e.code.as_str());
    let conflicts: Vec<String> = s
        .conflicts
        .iter()
        .flatten()
        .filter(|c| c.stops_update)
        .map(|c| {
            let note = conflicts::tree_note(c).unwrap_or_else(|| conflicts::kind(c));
            format!("{}：{note}", c.path)
        })
        .collect();
    // 错误说的就是下面列着的冲突时不重复；别的原因要一起说
    let repeats = conflicts::is_conflict_code(code.unwrap_or_default());
    let todo = match code {
        Some(_) if !conflicts.is_empty() && !repeats => {
            "先处理下面的冲突和上次的失败原因，再点「继续」"
        }
        _ if !conflicts.is_empty() => "先在 TortoiseSVN 里处理下面的冲突，再点「继续」",
        Some("sync_in_update_conflict") if s.conflicts.is_some() => {
            "冲突都处理好了，点「继续」把这次更新跑完"
        }
        Some("sync_in_update_conflict") => "先在 TortoiseSVN 里解决（Resolve）冲突，再点「继续」",
        Some("sync_in_files_in_use") => "关掉打开着这些文件的程序，再点「继续」",
        Some(_) => "按下面上次失败的说明处理好，再点「继续」",
        None => "点「继续」把这次更新跑完",
    };
    let place = match &j.orig_branch {
        Some(b) => format!("分支 {b} 上"),
        None => "你的分支上".to_string(),
    };
    let mut where_is = vec![match s.wip.commits {
        None => format!("提交都在{place}"),
        Some(0) => format!("{place}没有新提交"),
        Some(n) => format!("{n} 个提交在{place}"),
    }];
    if let Some(n) = s.wip.stash_files.filter(|n| *n > 0) {
        where_is.push(format!("{n} 个没提交的文件在 stash 里"));
    }
    let mut detail = format!(
        "你的改动没丢：{}。现在工作区是服务器原版，不是你的分支，别在这里改文件。",
        where_is.join("，")
    );
    if !s.edited.is_empty() {
        detail.push_str(&format!(
            "\n\n有程序改了下面这些 git 管的文件。先让它停下，否则点「继续」会被拦下：\n{}",
            sheet::listed(&s.edited)
        ));
    }
    let other = |_: &&_| conflicts.is_empty() || !repeats;
    if let Some(e) = j.last_error.as_ref().filter(other) {
        detail.push_str(&format!("\n\n上次失败的原因：{}", e.message));
    }
    let title = "这次更新没走完，工作区停在服务器原版上";
    let mut b = finishing(Banner::new(Tone::Danger, title, todo, detail), j);
    b.files = conflicts;
    b.open = true;
    b
}

/// 手写的、或别的版本写的记录，阶段可能是别的流程的。认不出也要有话说。
fn unknown_phase(j: &Journal) -> String {
    let phase = serde_json::to_value(j.phase).unwrap_or_default();
    format!(
        "停在「{}」这一步，这个版本还不认识它。请不要手工去动 stash 或分支指针，记录都还在。",
        phase.as_str().unwrap_or_default()
    )
}

/// 更新、手动跟进停下时，回答「我的东西现在在哪」。
fn stopped_update(j: &Journal) -> Option<String> {
    let text = match j.phase {
        Phase::Start => "流程刚开始，还没有动过工作目录里的任何东西。",
        Phase::Stashing => "正要把未提交的改动压进 stash，但压没压成还不确定。不要自己去 apply 任何 stash 条目：挑错条目会把别的改动覆盖到你的工作区上。",
        Phase::Stashed => "未提交的改动已经压进 stash，它的编号已经记下来了，东西没丢。工作目录看起来是空的，那是正常的。",
        Phase::CapturingBaseline => "正在录新基线。旧基线还在原处，磁盘上的文件一个都没动。",
        Phase::PublishingBaseline => "新基线可能已经发布，但工作分支还没恢复到原来那条。",
        Phase::BaselineReady => "新基线已经就位，只差切回你原来的分支。",
        Phase::Rebase => "停在 rebase 冲突上。冲突文件在「本地改动」里看得到，还有没解决的文件时，点「继续」什么都不改，只提示还剩哪些。",
        Phase::ApplyingStash if j.rolling_back => "这次已经退回，分支回到了原来的位置，正在把未提交的改动放回来。改动的备份一直在 stash 里。",
        Phase::ApplyingStash => "基线已经更新，正在把未提交的改动放回来。改动的备份一直在 stash 里。",
        _ => return None,
    };
    Some(text.to_string())
}

/// 交付没收尾：先回答「交上去没有」。
fn delivery(j: &Journal) -> Banner {
    let branch = j.orig_branch.as_deref().unwrap_or("你的分支");
    let parked = "现在暂时停在交付途中的中间位置，不要在这里改代码。";
    let (title, detail) = match j.phase {
        Phase::Prepare | Phase::BuildingDeliver | Phase::DeliverBuilt => (
            "交付被打断了，还没提交".to_string(),
            "SVN 上什么都没发生，你的文件也没动过，只剩一个临时记录。".to_string(),
        ),
        Phase::CheckedOut | Phase::SvnStaged => (
            "交付被打断了，还没提交".to_string(),
            format!("SVN 上还没有提交。为了交付，磁盘暂时换成了要提交的版本，本地补丁暂时不在磁盘上。{parked}收尾时会切回 {branch}。"),
        ),
        Phase::Committing => {
            let from = j
                .expected_start_rev
                .map(|r| format!("从 r{} 起", r + 1))
                .unwrap_or_default();
            return Banner::new(
                Tone::Danger,
                "交付状态未知",
                "先查清交上去没有，在那之前不要再交付同样的改动",
                format!(
                    "提交已经发出，但没有收到 SVN 的答复，不知道成没成功。请在 TortoiseSVN 的 Show log 里{from}找提交信息为「{}」的 revision（它带着属性 mygitclient:opid={}）。",
                    j.commit_message.as_deref().unwrap_or_default(),
                    j.opid
                ),
            );
        }
        Phase::PostCommit | Phase::PublishingBaseline | Phase::RestoringBranch => {
            let rev = j.committed_rev.map(|r| format!("（r{r}）")).unwrap_or_default();
            let left = if j.phase == Phase::RestoringBranch {
                "本地补丁还没放回"
            } else {
                "还差收尾"
            };
            (
                format!("交付已提交{rev}，{left}"),
                format!("{branch} 的改动已经在 SVN 上了，不会丢，也不会重复提交。{parked}收尾时会切回 {branch}。"),
            )
        }
        _ => ("上次交付没有正常结束".to_string(), unknown_phase(j)),
    };
    Banner::new(Tone::Danger, title, FINISH, detail)
}

/// 工作副本和基线对不上，或者分支没跟上基线。
fn out_of_step(status: &SyncStatus, skip: Option<&auto::Skip>) -> Option<Banner> {
    Some(match &status.verdict {
        SyncVerdict::InSync if !status.head_behind_base => return None,
        SyncVerdict::InSync => Banner::new(
            Tone::Warn,
            "当前分支落后 SVN 基线",
            "点「跟进」把提交接到新基线上",
            "基线已经前进，当前分支还停在更早的基线上，「本地改动」里会多出基线带进来的文件，它们不是你改的。跟进不会改动工作目录里的文件；磁盘上还是旧内容，或者有冲突时，会先问你要不要手动跟进。",
        )
        .with(Action::Follow, "跟进"),
        SyncVerdict::WcLocked { dirs } => {
            let target = match dirs.as_slice() {
                [one] if one == "." => "工作副本根目录",
                [_] => "该目录",
                _ => "这些目录",
            };
            Banner::new(
                Tone::Quiet,
                "SVN 正在更新…",
                "等它做完，这条提示会自己消失",
                format!(
                    "工作副本被 SVN 锁着（{}），可能是 TortoiseSVN 或 IDE 的 SVN 操作正在进行。一直不消失的话，说明上次操作中途断了，请在 TortoiseSVN 里对{target}执行 Clean up。",
                    locked_dirs(dirs)
                ),
            )
        }
        SyncVerdict::ExternallyAdvanced {
            changed,
            added,
            removed,
        } => {
            let line = |c: &ExternalChange| {
                let author = c.author.as_deref().map(|a| format!("  {a}"));
                format!("{}  r{}{}", c.path, c.rev, author.unwrap_or_default())
            };
            let mut files: Vec<String> = changed.iter().map(line).collect();
            files.extend(added.iter().map(|c| format!("{}（新增）", line(c))));
            // 本地分不出是在 SVN 上删了，还是这个目录没拉下来，不写「已删除」
            files.extend(removed.iter().map(|p| format!("{p}（工作副本里已没有）")));
            let mut b = Banner::new(
                Tone::Warn,
                format!("SVN 侧有 {} 个文件有新内容", files.len()),
                if skip.is_some() {
                    "没有自动跟进，原因见「详情」"
                } else {
                    "先跟进，再提交你自己的改动"
                },
                format!(
                    "{}这些文件在 TortoiseSVN 里提交或更新过，基线还停在旧的内容上（r{}）。此刻「本地改动」里会把它们也算进去，它们不是你改的。跟进不会改动工作目录里的文件。",
                    skip.map(|s| format!("{}\n\n", auto::skip_text(s)))
                        .unwrap_or_default(),
                    status.baseline_rev
                ),
            )
            .with(Action::Follow, "跟进");
            b.files = files;
            b
        }
        SyncVerdict::PinnedReset {
            node_rev,
            baseline_rev,
            external,
        } => {
            let mut b = Banner::new(
                Tone::Warn,
                "白名单被拽回了 external 的固定 revision",
                "复制命令，在工作副本根目录运行",
                format!("`{external}` 被 svn:externals 钉在 r{node_rev}，而基线记的是 r{baseline_rev}。最常见的成因是在项目根跑了一次递归 svn update。不需要重建基线，把那个目录单独更新回来即可。"),
            )
            .with(Action::Check, "体检");
            // 路径里可能有空格
            b.command = Some(format!("svn update \"{external}\""));
            b
        }
        SyncVerdict::Diverged {
            node_rev,
            baseline_rev,
        } => Banner::new(
            Tone::Danger,
            "工作副本被回退到了基线之前",
            "用 TortoiseSVN 更新回来，或者重建基线",
            format!("有文件被回退到了 r{node_rev}，而基线记着它在 r{baseline_rev}。基线比磁盘还新，任何基于它的比较都不成立。重建会按磁盘现在所在的版本录一条新基线，工作目录里的文件和你的分支都不动。"),
        )
        .with(Action::Rebuild, "重建基线…")
        .with(Action::Check, "体检"),
    })
}

fn locked_dirs(dirs: &[String]) -> String {
    const SHOWN: usize = 10;
    // 根被锁时引擎只给这一条
    if dirs.iter().any(|d| d == ".") {
        return "整个工作副本".to_string();
    }
    let shown: Vec<&str> = dirs.iter().take(SHOWN).map(String::as_str).collect();
    let shown = shown.join("、");
    if dirs.len() > SHOWN {
        format!("{shown}……等 {} 个目录", dirs.len())
    } else {
        shown
    }
}

/// 要提交的文件里有 SVN 带进来、还没跟进的内容时，提交前先问。先提交的话它们会被记成
/// 用户自己的改动，以后跟进就冲突。
///
/// 只看暂存的文件在不在清单里，不是「有新内容就问」：那样每次提交都会弹。
pub fn before_commit(staged: &[String], status: &SyncStatus) -> Option<Confirm> {
    const LISTED: usize = 12;
    // Windows 上大小写可能和 SVN 记的不一样
    let key = |p: &str| p.replace('\\', "/").to_lowercase();
    let mut from_svn = HashSet::new();
    if let SyncVerdict::ExternallyAdvanced {
        changed,
        added,
        removed,
    } = &status.verdict
    {
        from_svn.extend(changed.iter().chain(added).map(|c| key(&c.path)));
        from_svn.extend(removed.iter().map(|p| key(p)));
    }
    // 两份清单互不包含：又更新了一次、分支同时还落后着
    if status.head_behind_base {
        from_svn.extend(status.behind_paths.iter().map(|p| key(p)));
    }
    let hits: Vec<&String> = staged
        .iter()
        .filter(|p| from_svn.contains(&key(p)))
        .collect();
    if hits.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = hits.iter().take(LISTED).map(|p| format!("  {p}")).collect();
    if hits.len() > LISTED {
        lines.push(format!("  …还有 {} 个", hits.len() - LISTED));
    }
    Some(Confirm {
        title: "先处理 SVN 侧的变化再提交".to_string(),
        message: format!(
            "已暂存的这些文件里，有 SVN 带来的变化，不是你改的：\n{}\n\n建议先取消，按顶部的提醒跟进，或者先把缺的文件更新回来，再提交你自己的改动。",
            lines.join("\n")
        ),
        warning: Some(
            "现在提交，SVN 带进来的内容会被记成你的提交；SVN 之后再改同一处，跟进就会冲突，甚至静默合错。"
                .to_string(),
        ),
        ok: "仍然提交",
    })
}

#[cfg(test)]
#[path = "svn_tests.rs"]
mod tests;
