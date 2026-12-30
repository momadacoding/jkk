//! 从 SVN 更新、手动跟进：停下和做完时说什么，继续和放弃之前问什么。
//! 移植自 `src/engine/svnSyncIn.ts`、`svnFollow.ts`、`syncRecovery.ts`。

use jkk_core::engine::svn_journal::{Flow, Journal, Phase};
use jkk_core::engine::svn_sync_in::SyncInOutcome;

use super::sheet::{listed, short, Said, Sheet};
use crate::changes::confirm::Confirm;

fn said(attention: bool, title: impl Into<String>, summary: &str, detail: String) -> Said {
    let title = title.into();
    let mut sheet = Sheet::new(title.clone());
    sheet.text(&detail);
    Said {
        attention,
        title,
        summary: summary.to_string(),
        sheet: Some(sheet),
    }
}

/// `staged`：开始前暂存着的文件。更新完它们都变成未暂存，要说一声。
pub fn outcome(o: &SyncInOutcome, manual: bool, staged: &[String]) -> Said {
    let what = if manual { "手动跟进" } else { "更新" };
    let gave_up = format!("已放弃这次{what}");
    let back = if manual {
        "分支回到了手动跟进之前的位置。"
    } else {
        "分支已回到更新前的位置。"
    };
    let backup = |oid: &str| format!("stash 列表里的 mygitclient-sync:…（{}）", short(oid));
    match o {
        SyncInOutcome::Done { new_rev } => {
            let title = format!("{what}完成，现在是 r{new_rev}");
            if manual || staged.is_empty() {
                return Said {
                    attention: false,
                    title,
                    summary: String::new(),
                    sheet: None,
                };
            }
            said(
                false,
                title,
                "之前暂存的文件要重新暂存",
                format!(
                    "改动内容都放回来了，但下面这些文件的「已暂存」状态没有保留：\n{}",
                    listed(staged)
                ),
            )
        }
        SyncInOutcome::Aborted => Said {
            attention: false,
            title: gave_up,
            summary: if manual {
                "未提交的改动和暂存都已放回，基线保持在新的位置"
            } else {
                "已回到更新前的分支，未提交的改动已放回"
            }
            .to_string(),
            sheet: None,
        },
        SyncInOutcome::RebaseConflict { files } => said(
            true,
            format!("{what}遇到冲突"),
            "在「本地改动」里改好并暂存，再点「我已解决，继续」",
            format!(
                "把你的提交重放到新基线上时有冲突：\n{}\n\n在「本地改动」里改好这些文件并暂存，然后点顶部横幅上的「我已解决，继续」。想回到{what}之前，点「放弃」。",
                listed(files)
            ),
        ),
        SyncInOutcome::StashConflict { files, stash_oid } => said(
            true,
            "放回未提交的改动时有冲突",
            "改好并暂存，再点「我已处理，继续」",
            format!(
                "{}\n{}\n\n改好并暂存之后点顶部横幅上的「我已处理，继续」。改动的原始备份一直在 {}。",
                if manual {
                    "分支已经重放到新基线上，但你未提交的改动与它冲突了，「已暂存」的状态也没保住："
                } else {
                    "更新已经完成，但你未提交的改动与新代码冲突了："
                },
                listed(files),
                backup(stash_oid)
            ),
        ),
        SyncInOutcome::StashBlocked {
            collisions,
            stash_oid,
        } => said(
            true,
            "未提交的改动还没放回来",
            "先挪走同名的文件，再点「我已处理，继续」",
            format!(
                "磁盘上已经有与你的未跟踪文件同名的文件，直接放回会覆盖其中一边：\n{}\n\n把这些文件挪到别处（或改名）之后点顶部横幅上的「我已处理，继续」。一个字节都还没放回，备份在 {}。",
                listed(collisions),
                backup(stash_oid)
            ),
        ),
        SyncInOutcome::Released {
            stash_oid,
            rolled_back,
        } => said(
            true,
            if *rolled_back {
                format!("{gave_up}，改动没有自动放回")
            } else {
                format!("{what}已结束，改动没有自动放回")
            },
            "备份在 stash 里，不要清掉",
            format!(
                "{}未提交的改动没有（完整）放回来。如果刚才有冲突，文件里可能还留着冲突标记，请自己处理。\n\n原始备份一直是 {}，需要时自己取回，不要当成垃圾清掉。",
                if *rolled_back { back } else { "分支已经在新基线上。" },
                backup(stash_oid)
            ),
        ),
        SyncInOutcome::Settled {
            stash_oid,
            rolled_back,
        } => said(
            false,
            if *rolled_back {
                gave_up
            } else {
                format!("{what}完成")
            },
            "改动的备份还留在 stash 里",
            format!(
                "{}未提交的改动按你处理后的样子留在工作区里。\n\n为防万一，改动的原始备份没有删，是 {}。确认工作区里的内容没问题之后，可以自己把它删掉。",
                if *rolled_back { back } else { "" },
                backup(stash_oid)
            ),
        ),
        SyncInOutcome::StageLost {
            new_rev,
            stash_oid,
            files,
        } => said(
            true,
            if new_rev.is_none() {
                format!("{gave_up}，暂存状态没保住")
            } else {
                format!("{what}完成，暂存状态没保住")
            },
            "改动都在，要重新暂存",
            format!(
                "{}{}",
                if new_rev.is_none() { back } else { "" },
                stage_lost(stash_oid.as_deref(), files)
            ),
        ),
        SyncInOutcome::FollowDrift {
            changed,
            resurrected,
            before,
            stash_oid,
            stage_lost: lost,
            audit_error,
            ..
        } => {
            let mut parts = Vec::new();
            match audit_error {
                Some(why) => parts.push(format!(
                    "分支已经在新基线上，但收尾核对没能跑完，没法确认磁盘上的内容都对。\n核对失败的原因：{why}"
                )),
                None => parts.push("分支已经在新基线上，但收尾核对发现有文件不对，请看一下。".to_string()),
            }
            if !changed.is_empty() {
                let untracked = if stash_oid.is_some() {
                    format!("\n跟进前还没被 git 跟踪的文件，从它的第三个父提交取：\ngit restore --source=\"{before}^3\" --worktree -- <文件>")
                } else {
                    String::new()
                };
                parts.push(format!(
                    "下面这些文件跟进后的内容和跟进前不一样：\n{}\n\n如果是你刚才解决冲突时有意改的，可以忽略；否则多半是重放时被合错了（git 没有报冲突）。跟进前的版本可以这样查看、取回（在仓库根目录执行）：\n· 查看：git show \"{before}:<文件>\"\n· 写回磁盘（不动暂存区）：git restore --source=\"{before}\" --worktree -- <文件>{untracked}\n跟进前根本不存在的文件没有旧版本可取，不需要的话直接删掉。",
                    listed(changed)
                ));
            }
            if !resurrected.is_empty() {
                parts.push(format!(
                    "下面这些文件还在重放后的分支里，但 SVN 新基线里已经没有了：\n{}\n\n多半是 SVN 上已经删除或改名、又被旧的提交带了回来。确认不需要的话：\n· 磁盘上没有的：「本地改动」里显示为删除，提交这条删除即可\n· 磁盘上还在的：用 git rm --cached -- <文件> 只从 git 里删、不动磁盘上那份，再提交",
                    listed(resurrected)
                ));
            }
            if let Some(oid) = stash_oid {
                parts.push(format!(
                    "跟进前的未提交改动没有删，原始备份是 {}。它可能是正确内容唯一的副本，核对完之后再自己删掉。",
                    backup(oid)
                ));
            }
            if let Some(files) = lost {
                parts.push(stage_lost(stash_oid.as_deref(), files));
            }
            said(
                true,
                if audit_error.is_some() {
                    "手动跟进完成，但收尾核对没跑成"
                } else {
                    "手动跟进完成，但有文件和跟进前不一样"
                },
                "请看一下哪些文件不对",
                parts.join("\n\n"),
            )
        }
    }
}

fn stage_lost(stash: Option<&str>, files: &[String]) -> String {
    let head = "未提交的改动内容都放回来了，但「已暂存」的状态没保住，现在都显示为未暂存。";
    let Some(oid) = stash else {
        return format!("{head}需要的话重新暂存一次。");
    };
    let place = format!("stash 列表里的 mygitclient-sync:…（{oid}）");
    if files.is_empty() {
        return format!(
            "{head}暂存的内容磁盘上都有。为防万一，原始备份没有删，是{place}，确认没问题之后可以自己删掉。"
        );
    }
    format!(
        "{head}下面这些文件暂存的版本与磁盘上的不同：\n{}\n\n暂存的那一份没有丢，原样留在{place}，不要当成垃圾清掉。取回办法：\n· 查看：git show {oid}^2:<文件>\n· 放回暂存区（不动磁盘）：git restore --source={oid}^2 --staged -- <文件>",
        listed(files)
    )
}

/// 停下的那一次还能不能在这里继续、放弃：（继续按钮的字，放弃按钮的字）。
pub(super) fn buttons(j: &Journal) -> (Option<&'static str>, Option<&'static str>) {
    let abort = if j.flow == Flow::FollowManual {
        "放弃，回到手动跟进前"
    } else {
        "放弃，回到更新前"
    };
    match j.phase {
        Phase::Start => (None, Some("清除这条记录")),
        Phase::Rebase => (Some("我已解决，继续"), Some(abort)),
        Phase::ApplyingStash => (Some("我已处理，继续"), Some("不再自动放回")),
        Phase::Stashing
        | Phase::Stashed
        | Phase::CapturingBaseline
        | Phase::PublishingBaseline
        | Phase::BaselineReady => (Some("继续"), Some(abort)),
        _ => (None, None),
    }
}

/// 继续之前问什么。解完冲突的不问：按钮上写的就是「我已解决」。
pub fn ask_continue(j: &Journal) -> Option<Confirm> {
    let manual = j.flow == Flow::FollowManual;
    let what = if manual { "手动跟进" } else { "更新" };
    let message = match (j.flow, j.phase) {
        (Flow::Follow, _) => "把上次中断的跟进走完。走不下去时会先把分支移回原处，再重新跟进一次。不会写工作区里的文件。".to_string(),
        // 往前收尾还是写回原样由引擎查了再定，没有要用户选的
        (Flow::GroupCommit, _) | (_, Phase::Rebase) => return None,
        (_, Phase::ApplyingStash) => format!("确认冲突已解决（或同名文件已挪走）。会结束这次{what}；如果刚才放回时有冲突，原始备份会留在 stash 列表里，由你确认后自己删。"),
        _ => format!("从中断的地方接着走完这次{what}。"),
    };
    Some(Confirm {
        title: if j.flow == Flow::Follow {
            "继续跟进".to_string()
        } else {
            format!("继续{what}")
        },
        message,
        warning: None,
        ok: "继续",
    })
}

pub fn ask_abort(j: &Journal) -> Confirm {
    let manual = j.flow == Flow::FollowManual;
    let what = if manual { "手动跟进" } else { "更新" };
    let behind = "放回未提交的改动。基线已经是新的，你的分支会落后于它，之后再跟进。";
    let message = match j.phase {
        Phase::Start => {
            format!("上次{what}在动手之前就中断了，清除这条记录即可，不会改动任何文件。")
        }
        Phase::Rebase => format!("中止重放，分支回到{what}之前的位置，{behind}"),
        Phase::ApplyingStash => format!("结束这次{what}，不再自动放回改动。stash 里的备份（mygitclient-sync:…）会留着，你可以之后自己取回。"),
        _ if manual => format!("回到手动跟进之前的分支，{behind}"),
        phase => {
            let mut text = "回到更新前的分支，放回未提交的改动。SVN 那一侧已经更新的部分不会退回，基线还没跟上时顶部会提示，点「跟进」即可。".to_string();
            if matches!(
                phase,
                Phase::Stashed | Phase::CapturingBaseline | Phase::PublishingBaseline
            ) {
                text.push_str("\n\n已经被换成新版本的 git 管文件保留服务器上的内容，显示为未提交的改动，跟上之后自动对上；其中有你提交过或正在改的文件时不能放弃，只能点「继续」把更新跑完。");
            }
            text
        }
    };
    Confirm {
        title: format!("放弃这次{what}"),
        message,
        warning: None,
        ok: "放弃",
    }
}

/// 会写工作区，所以要问。
pub fn ask_manual() -> Confirm {
    Confirm {
        title: "手动跟进".to_string(),
        message: "把分支重放到已经发布的基线上：未提交的改动先收起来，冲突由你解决，最后把改动放回来。不切到基线，也不跑 svn update，基线保持原样。".to_string(),
        warning: Some(MANUAL_WARNING.to_string()),
        ok: "手动跟进",
    }
}

pub(super) const MANUAL_WARNING: &str = "这一步会写工作区里的文件，Unity 之类的工具可能会重新导入。暂存状态会尽量保住；保不住时改动内容都在，暂存的那一份留在 stash 里，结束时会告诉你。";
