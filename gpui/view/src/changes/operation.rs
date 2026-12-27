//! 合并、rebase 等停在半路时顶部那条横幅，以及放弃前的确认框。
//! 移植自 `src/engine/conflicts.ts` 的 `repoStateBanner` 与 `operationControls`。

use jkk_core::engine::operation::AbortPlan;

use super::confirm::Confirm;

/// 一种能继续、能放弃的操作。
struct Kind {
    /// 给人看的名字
    name: &'static str,
    /// git 的子命令
    command: &'static str,
    /// 一次处理多个提交
    sequence: bool,
}

fn kind(state: &str) -> Option<Kind> {
    let (name, command, sequence) = match state {
        "merge" => ("合并", "merge", false),
        "rebase" => ("rebase", "rebase", false),
        "cherry-pick" => ("cherry-pick", "cherry-pick", false),
        "revert" => ("revert", "revert", false),
        "cherry-pick-sequence" => ("cherry-pick", "cherry-pick", true),
        "revert-sequence" => ("revert", "revert", true),
        "am" => ("am", "am", false),
        _ => return None,
    };
    Some(Kind {
        name,
        command,
        sequence,
    })
}

/// 中文紧挨着中文，英文名前空一格：「继续合并」「继续 rebase」。
fn spaced(name: &str) -> String {
    if name.is_ascii() {
        format!(" {name}")
    } else {
        name.to_string()
    }
}

/// 横幅上的字和两个按钮。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub text: String,
    pub continue_label: String,
    /// 「继续」实际做了什么
    pub continue_tip: String,
    /// 有值时「继续」点不了，这句话说原因
    pub continue_blocked: Option<String>,
    pub abort_label: String,
    /// 继续之后还会合并后面的提交，要先查 merge driver 配没配
    pub replays_more: bool,
}

/// `state` 是 `repo::state` 的结果；没有停在半路时返回 None。
pub fn banner(state: &str, conflicts: usize) -> Option<Banner> {
    let kind = kind(state)?;
    let Kind { name, command, .. } = kind;
    let head = if kind.sequence {
        format!("{command} in progress（一次处理多个提交）")
    } else {
        format!("{command} in progress")
    };
    let finished_by_commit = matches!(state, "merge" | "cherry-pick" | "revert");
    let text = if conflicts > 0 {
        format!("{head} · {conflicts} 个文件有冲突")
    } else if finished_by_commit {
        // 不说「已全部解决」：`merge --no-commit` 停下时本来就没有冲突
        format!("{head} · 没有未解决的冲突，提交以完成{}", spaced(name))
    } else {
        head
    };
    let run = format!("git {command} --continue");
    let continue_tip = match state {
        "merge" => {
            format!("用 git 生成的说明提交合并（{run}）。要自己写说明，用下方的「提交合并」")
        }
        "rebase" => format!("提交当前这一个，接着重放剩下的提交（{run}）"),
        "am" => format!("提交当前这个补丁，接着应用剩下的（{run}）"),
        _ if kind.sequence => format!("提交当前这一个，接着处理剩下的提交（{run}）"),
        _ => format!("用原提交的说明提交（{run}）"),
    };
    Some(Banner {
        text,
        continue_label: format!("继续{}", spaced(name)),
        continue_tip,
        continue_blocked: (conflicts > 0)
            .then(|| format!("还有 {conflicts} 个冲突文件未解决，解决并暂存之后才能继续")),
        abort_label: format!("放弃{}", spaced(name)),
        replays_more: kind.sequence || state == "rebase",
    })
}

/// 放弃之前问什么。会丢什么以引擎算出的 `plan` 为准；`open`：还开在外部合并工具里的文件。
pub fn describe_abort(plan: &AbortPlan, open: &[String]) -> Option<Confirm> {
    let kind = kind(&plan.state)?;
    let Kind { name, command, .. } = kind;
    let back = if matches!(plan.state.as_str(), "rebase" | "am") {
        format!("分支回到 {name} 开始之前的提交")
    } else if name.is_ascii() {
        format!("HEAD、暂存区和工作区回到 {name} 开始之前")
    } else {
        format!("HEAD、暂存区和工作区回到{name}开始之前")
    };
    let also = match plan.state.as_str() {
        "rebase" => "已经重放的提交不会留在分支上，",
        "cherry-pick-sequence" => "这一批里已经挑过来的提交也会撤掉，",
        "revert-sequence" => "这一批里已经撤销的提交也会撤掉，",
        "am" => "已经应用的补丁不会留在分支上，",
        _ => "",
    };
    let mut parts = vec![
        format!("{back}（git {command} --abort）。{also}解决过的冲突都会丢掉。"),
        "已经暂存、还没提交的改动也一起丢掉，包括和它无关的。".to_string(),
    ];
    if plan.state == "merge" {
        parts
            .push("合并开始前工作区里就有未提交的改动时，git 不保证能把它们原样还原。".to_string());
    }
    if plan.state == "am" {
        parts.push("停下之后自己又提交过的话，git 会留着那些提交，分支不回退。".to_string());
    }
    if !open.is_empty() {
        parts.push(format!(
            "这些文件还在合并工具里开着，先关掉它们；放弃之后再存盘，会把合并结果写回来：\n  {}",
            open.join("\n  ")
        ));
    }
    let warning = (!plan.lost.is_empty()).then(|| {
        let files: Vec<String> = plan.lost.iter().map(|p| format!("  {p}")).collect();
        format!(
            "这 {} 个文件里没提交的内容会丢掉，找不回来：\n{}",
            files.len(),
            files.join("\n")
        )
    });
    let ok = match command {
        "merge" => "放弃合并",
        "rebase" => "放弃 rebase",
        "cherry-pick" => "放弃 cherry-pick",
        "revert" => "放弃 revert",
        _ => "放弃 am",
    };
    Some(Confirm {
        title: format!("放弃这次{}？", spaced(name)),
        message: parts.join("\n\n"),
        warning,
        ok,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;

    const ALL: [&str; 7] = [
        "merge",
        "rebase",
        "cherry-pick",
        "revert",
        "cherry-pick-sequence",
        "revert-sequence",
        "am",
    ];

    fn text(state: &str, conflicts: usize) -> String {
        banner(state, conflicts).unwrap().text
    }

    fn plan(state: &str, lost: &[&str]) -> AbortPlan {
        let mut plan = AbortPlan::default();
        plan.state = state.into();
        plan.lost = lost.iter().map(|p| p.to_string()).collect();
        plan
    }

    #[test]
    fn nothing_in_progress_has_no_banner() {
        // stash 撞出的冲突不留状态，没有可继续、可放弃的
        assert_eq!(banner("normal", 2), None);
        assert_eq!(banner("bisect", 0), None);
    }

    #[test]
    fn the_banner_counts_conflicts_or_says_how_to_finish() {
        assert_eq!(text("merge", 3), "merge in progress · 3 个文件有冲突");
        assert_eq!(
            text("merge", 0),
            "merge in progress · 没有未解决的冲突，提交以完成合并"
        );
        assert_eq!(
            text("cherry-pick", 0),
            "cherry-pick in progress · 没有未解决的冲突，提交以完成 cherry-pick"
        );
        // 停在 edit 上本来就没有冲突，提交一下也不算完
        assert_eq!(text("rebase", 0), "rebase in progress");
        assert_eq!(
            text("cherry-pick-sequence", 0),
            "cherry-pick in progress（一次处理多个提交）"
        );
        assert_eq!(
            text("revert-sequence", 2),
            "revert in progress（一次处理多个提交） · 2 个文件有冲突"
        );
    }

    #[test]
    fn continue_waits_for_the_conflicts() {
        assert_eq!(
            banner("merge", 2).unwrap().continue_blocked.as_deref(),
            Some("还有 2 个冲突文件未解决，解决并暂存之后才能继续")
        );
        for state in ALL {
            assert_eq!(banner(state, 0).unwrap().continue_blocked, None, "{state}");
        }
    }

    #[test]
    fn buttons_are_named_after_the_operation() {
        let labels = |state| {
            let b = banner(state, 0).unwrap();
            (b.continue_label, b.abort_label)
        };
        assert_eq!(labels("merge"), ("继续合并".into(), "放弃合并".into()));
        assert_eq!(
            labels("rebase"),
            ("继续 rebase".into(), "放弃 rebase".into())
        );
        assert_eq!(labels("revert-sequence").0, "继续 revert");
        assert!(banner("merge", 0)
            .unwrap()
            .continue_tip
            .contains("提交合并"));
        assert!(banner("am", 0)
            .unwrap()
            .continue_tip
            .contains("git am --continue"));
    }

    #[test]
    fn only_operations_with_more_commits_ahead_replay_more() {
        let more: Vec<&str> = ALL
            .into_iter()
            .filter(|s| banner(s, 0).unwrap().replays_more)
            .collect();
        assert_eq!(more, ["rebase", "cherry-pick-sequence", "revert-sequence"]);
    }

    #[test]
    fn aborting_says_what_is_lost() {
        for state in ALL {
            let c = describe_abort(&plan(state, &[]), &[]).unwrap();
            assert!(c.message.contains("解决过的冲突"), "{state}");
            assert!(c.message.contains("--abort"), "{state}");
            assert!(c.message.contains("已经暂存"), "{state}");
            assert_eq!(c.warning, None, "{state}");
            assert!(c.title.contains(c.ok.trim_start_matches("放弃").trim()));
        }
        let message = |state| describe_abort(&plan(state, &[]), &[]).unwrap().message;
        assert!(message("cherry-pick-sequence").contains("已经挑过来的提交"));
        assert!(message("revert-sequence").contains("已经撤销的提交"));
        assert!(message("rebase").contains("已经重放的提交"));
        assert!(message("merge").contains("不保证"));
        assert!(!message("am").contains("rebase"));
        assert!(message("am").contains("分支不回退"));
        assert!(!message("merge").contains("合并工具"));
        let open = describe_abort(&plan("merge", &[]), &["Code/A.cs".into()]).unwrap();
        assert!(open.message.contains("合并工具里开着") && open.message.contains("Code/A.cs"));
    }

    #[test]
    fn aborting_a_rebase_lists_the_files_whose_edits_are_lost() {
        let c = describe_abort(&plan("rebase", &["Code/A.cs", "b.txt"]), &[]).unwrap();
        assert_eq!(
            c.warning.as_deref(),
            Some("这 2 个文件里没提交的内容会丢掉，找不回来：\n  Code/A.cs\n  b.txt")
        );
    }
}
