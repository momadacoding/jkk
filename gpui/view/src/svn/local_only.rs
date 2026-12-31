//! 「仅本地」：给提交加减标记、拆出一部分文件、把被 SVN 更新盖掉的补丁放回磁盘。
//! 移植自 `src/engine/localOnlyEdit.ts` 和 `svnFollow.ts` 里「放回」那几段。

use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::svn_local_only_edit::EditOutcome;
use jkk_core::engine::svn_restore_local_only::{PendingRestore, RestoreOutcome};

use super::sheet::{listed, Pick, Said, Sheet, Style};
use crate::changes::confirm::Confirm;

/// 改写的代价。确认框和选文件的框说同一句。
pub const REWRITES: &str = "当前分支上，这个提交和它之后的提交会换成新的提交号，内容不变；磁盘和暂存区的文件都不动。别的分支上如果也有这个提交，不会跟着改。";

/// 「短提交号 说明第一行」。
pub fn which(commit: &CommitNode) -> String {
    let id: String = commit.id.chars().take(7).collect();
    let title = commit.message.lines().next().unwrap_or_default();
    format!("{id} {title}")
}

/// 加上或取消标记之前问的。
pub fn ask_mark(commit: &CommitNode, on: bool) -> Confirm {
    let which = which(commit);
    let (title, what, ok) = if on {
        (
            "标为「仅本地」",
            "标上之后，它一直留在你的分支上，按组提交时不参与。它的内容还在磁盘上，用 TortoiseSVN 提交这些文件时要自己避开。",
            "标为仅本地",
        )
    } else {
        (
            "取消「仅本地」",
            "取消之后，它就是普通的本地提交，可以和别的提交一起提交到 SVN。",
            "取消仅本地",
        )
    };
    Confirm {
        title: title.to_string(),
        message: format!("{which}\n\n{what}\n\n{REWRITES}"),
        warning: None,
        ok,
    }
}

/// 选中的这些能不能拆，不能时说原因。引擎也会拒绝，这里先说。
pub fn split_problem(total: usize, chosen: usize) -> Option<&'static str> {
    if total < 2 {
        Some("这个提交只改了一个文件，没法拆。要让它上服务器，用「取消仅本地」")
    } else if chosen == 0 {
        Some("选出要上服务器的文件")
    } else if chosen == total {
        Some("全选等于取消「仅本地」，请用那一项")
    } else {
        None
    }
}

/// 改完之后要说的。改了什么图上看得到；只有别的分支还留着旧的那个，要专门说。
pub fn edited(o: &EditOutcome) -> Option<Said> {
    if o.other_branches.is_empty() {
        return None;
    }
    let mut sheet = Sheet::new("别的分支没有跟着改");
    sheet
        .text(&format!(
            "只改了当前分支 {}。下面这些分支上也有这个提交，留着的是改之前的样子：",
            o.branch
        ))
        .add(Style::Mono, &o.other_branches.join("\n"));
    Some(Said {
        attention: true,
        title: "别的分支没有跟着改".into(),
        summary: format!("{} 上还是旧的提交", o.other_branches.join("、")),
        sheet: Some(sheet),
    })
}

/// 磁盘上少了「仅本地」补丁的文件：顶部留一行，等用户选放回还是不放回。
pub fn missing(list: &[PendingRestore]) -> Option<Said> {
    if list.is_empty() {
        return None;
    }
    let title = format!("{} 个文件缺「仅本地」补丁", list.len());
    let mut sheet = Sheet::new(title.clone());
    sheet
        .text("跟进之后，这些文件在磁盘上是 SVN 的版本，分支里还多着「仅本地」的补丁，所以「本地改动」里显示成删掉了补丁。不要提交这样的改动，那会把补丁删掉。")
        .text("「放回」把补丁写回磁盘。「不放回」不动磁盘，只是不再提醒：补丁是你有意去掉的时候用。")
        .gap();
    for p in list {
        sheet
            .add(Style::Mono, &p.path)
            .pick(vec![Pick::Compare(DiffTarget::Worktree {
                from: "HEAD".into(),
                file: p.path.clone(),
            })]);
        if !p.commits.is_empty() {
            sheet.add(
                Style::Dim,
                &format!("    补丁来自 {}", p.commits.join("、")),
            );
        }
    }
    Some(Said {
        attention: true,
        title,
        summary: "磁盘上是 SVN 的版本。先别提交这些文件，那会把补丁删掉".into(),
        sheet: Some(sheet),
    })
}

/// 点了「放回」的结果。没放成的不会一直留在那一行里，原因要在这里说全。
pub fn restored(o: &RestoreOutcome) -> Said {
    let done = o.restored.len();
    if o.skipped.is_empty() {
        return Said {
            attention: false,
            title: format!("已放回 {done} 个文件的「仅本地」补丁"),
            summary: "SVN 里会显示为已修改，git 里是干净的".into(),
            sheet: None,
        };
    }
    let title = format!("{} 个文件没有放回「仅本地」补丁", o.skipped.len());
    let mut sheet = Sheet::new(title.clone());
    for s in &o.skipped {
        sheet
            .add(Style::Mono, &s.path)
            .add(Style::Dim, &format!("    {}", s.reason));
    }
    if done > 0 {
        sheet
            .gap()
            .add(Style::Heading, "已经放回的")
            .add(Style::Mono, &listed(&o.restored));
    }
    Said {
        attention: true,
        title,
        summary: if done > 0 {
            format!("另外 {done} 个已放回")
        } else {
            "一个文件都没写".into()
        },
        sheet: Some(sheet),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;
    use crate::sidebar::link::tests::commit;
    use jkk_core::engine::svn_restore_local_only::RestoreSkip;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn the_question_names_the_commit_and_what_changes() {
        let c = CommitNode {
            message: "note\n\nbody".into(),
            ..commit("1a2b3c4d5e", 0)
        };
        for on in [true, false] {
            let ask = ask_mark(&c, on);
            assert!(ask.message.starts_with("1a2b3c4 note\n"));
            assert!(ask.message.contains(REWRITES));
            assert!(ask.title.contains(if on { "标为" } else { "取消" }));
        }
    }

    #[test]
    fn a_split_needs_some_but_not_all() {
        assert!(split_problem(1, 1).unwrap().contains("取消仅本地"));
        assert!(split_problem(0, 0).is_some());
        assert!(split_problem(3, 0).unwrap().contains("选出"));
        assert!(split_problem(3, 3).unwrap().contains("全选"));
        assert_eq!(split_problem(3, 1), None);
        assert_eq!(split_problem(3, 2), None);
    }

    #[test]
    fn only_branches_left_behind_are_worth_saying() {
        let mut o = EditOutcome {
            branch: "work".into(),
            old_tip: "a".into(),
            tip: "b".into(),
            commit: "b".into(),
            other_branches: Vec::new(),
        };
        assert!(edited(&o).is_none());
        o.other_branches = v(&["old", "older"]);
        let said = edited(&o).unwrap();
        assert!(said.attention && said.summary.contains("old、older"));
    }

    #[test]
    fn missing_patches_say_where_they_come_from() {
        assert!(missing(&[]).is_none());
        let said = missing(&[PendingRestore {
            path: "Code/A.cs".into(),
            commits: v(&["1a2b3c4 note"]),
        }])
        .unwrap();
        assert_eq!(said.title, "1 个文件缺「仅本地」补丁");
        let text = said.sheet.unwrap().plain();
        assert!(text.contains("Code/A.cs") && text.contains("1a2b3c4 note"));
    }

    #[test]
    fn every_file_that_was_not_restored_has_its_reason() {
        let mut o = RestoreOutcome {
            restored: v(&["Code/A.cs"]),
            ..RestoreOutcome::default()
        };
        assert!(!restored(&o).attention);
        o.skipped = vec![RestoreSkip {
            path: "Code/B.cs".into(),
            reason: "busy".into(),
            retry: true,
        }];
        let said = restored(&o);
        assert!(said.attention && said.summary.contains("1 个已放回"));
        let text = said.sheet.unwrap().plain();
        assert!(text.contains("Code/B.cs") && text.contains("busy") && text.contains("Code/A.cs"));
        o.restored.clear();
        assert!(restored(&o).summary.contains("一个文件都没写"));
    }
}
