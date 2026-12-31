//! 提交行的右键菜单。移植自 `src/engine/commitActions.ts` 的 `commitMenu`。

use jkk_core::engine::graph::CommitNode;
use jkk_core::vcs::Capabilities;

use crate::changes::confirm::Confirm;
use crate::svn::group_commit::{parse_group, UNGROUPED};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitAction {
    NewBranch,
    NewTag,
    Checkout,
    CherryPick,
    Revert,
    SavePatch,
    CopyHash,
    CopyInfo,
    LocalOnlyOn,
    LocalOnlyOff,
    /// 从「仅本地」的提交里拆出一部分文件
    LocalOnlySplit,
    /// 打开按组提交，先选中这个提交所在的组
    GroupCommit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub action: CommitAction,
    pub label: String,
    /// 灰掉但占着位置：每一行的菜单长得一样，才点得顺手
    pub disabled: bool,
}

fn short(id: &str) -> String {
    id.chars().take(7).collect()
}

/// 后端没有的功能整条去掉；现在做不了的灰掉。SVN 的 revision 不是 git 提交，只能复制。
pub fn entries(commit: &CommitNode, is_head: bool, caps: &Capabilities) -> Vec<Entry> {
    use CommitAction::*;
    if commit.id.starts_with("svn:") {
        let copy = |action, label: &str| Entry {
            action,
            label: label.to_string(),
            disabled: false,
        };
        return vec![
            copy(CopyHash, "复制 revision 号"),
            copy(CopyInfo, "复制提交信息"),
        ];
    }
    let id = short(&commit.id);
    let local = own_local(commit, caps);
    let marked = local && commit.local_only;
    let group = own_group(commit, caps);
    [
        (NewBranch, "在这里新建分支…".to_string(), true),
        (NewTag, "在这里新建标签…".to_string(), caps.tags),
        (Checkout, format!("切换到 {id}…"), true),
        (CherryPick, format!("Cherry Pick {id}…"), caps.cherry_pick),
        (Revert, format!("Revert {id}…"), true),
        (SavePatch, "存为补丁…".to_string(), caps.patches),
        (CopyHash, "复制提交号".to_string(), true),
        (CopyInfo, "复制提交信息".to_string(), true),
        (LocalOnlyOn, "标为仅本地…".to_string(), local && !marked),
        (LocalOnlyOff, "取消仅本地…".to_string(), marked),
        (LocalOnlySplit, "拆出部分文件上服务器…".to_string(), marked),
        (
            GroupCommit,
            format!("按组提交「{group}」…"),
            group != UNGROUPED,
        ),
    ]
    .into_iter()
    .filter(|(_, _, there)| *there)
    .map(|(action, label, _)| Entry {
        action,
        label,
        disabled: action == Checkout && is_head,
    })
    .collect()
}

/// 混合仓库里自己的提交，不是基线。
fn own_local(commit: &CommitNode, caps: &Capabilities) -> bool {
    let baseline = commit.baseline_rev.is_some() || commit.baseline_floor.is_some();
    caps.vcs == "svn" && !baseline
}

/// 混合仓库里带 `[组名]` 的本地提交在哪一组。基线和仅本地的提交不参与。
fn own_group<'a>(commit: &'a CommitNode, caps: &Capabilities) -> &'a str {
    if !own_local(commit, caps) || commit.local_only {
        return UNGROUPED;
    }
    parse_group(&commit.message)
}

/// 会动工作区的三项先问一声；其余为 None。
pub fn confirm(action: CommitAction, commit: &CommitNode) -> Option<Confirm> {
    let id = short(&commit.id);
    let title = commit.message.lines().next().unwrap_or_default();
    let (what, message, ok) = match action {
        CommitAction::Checkout => (
            "切换到这个提交",
            format!("切换到 {id}？\n{title}\n\nHEAD 会变成游离状态（detached）：之后的新提交不属于任何分支，切走就不容易找回来。"),
            "切换到这个提交",
        ),
        CommitAction::CherryPick => (
            "Cherry Pick",
            format!("把 {id} 的改动作为一个新提交，加到当前分支上？\n{title}"),
            "Cherry Pick",
        ),
        CommitAction::Revert => (
            "Revert",
            format!("在当前分支上新建一个提交，撤销 {id} 的改动？\n{title}"),
            "Revert",
        ),
        _ => return None,
    };
    Some(Confirm {
        title: format!("{what} {id}"),
        message,
        warning: None,
        ok,
    })
}

#[cfg(test)]
mod tests {
    use super::CommitAction::*;
    use super::*;
    use crate::sidebar::link::tests::commit;

    const ID: &str = "d086703a1b2c3d4e5f60718293a4b5c6d7e8f901";

    fn actions(is_head: bool, caps: &Capabilities) -> Vec<CommitAction> {
        entries(&commit(ID, 0), is_head, caps)
            .iter()
            .map(|e| e.action)
            .collect()
    }

    #[test]
    fn own_svn_commits_can_be_marked_local_only() {
        let caps = Capabilities {
            vcs: "svn",
            ..Capabilities::all()
        };
        let of = |c: &CommitNode| -> Vec<CommitAction> {
            let all = entries(c, false, &caps);
            all.iter().map(|e| e.action).skip(8).collect()
        };
        let plain = commit(ID, 0);
        let marked = CommitNode {
            local_only: true,
            ..commit(ID, 0)
        };
        let baseline = CommitNode {
            baseline_rev: Some(3),
            ..commit(ID, 0)
        };
        assert_eq!(of(&plain), [LocalOnlyOn]);
        assert_eq!(of(&marked), [LocalOnlyOff, LocalOnlySplit]);
        assert_eq!(of(&baseline), []);
    }

    #[test]
    fn all_eight_in_a_stable_order_even_on_head() {
        let all = [
            NewBranch, NewTag, Checkout, CherryPick, Revert, SavePatch, CopyHash, CopyInfo,
        ];
        assert_eq!(actions(false, &Capabilities::all()), all);
        assert_eq!(actions(true, &Capabilities::all()), all);
    }

    #[test]
    fn an_svn_revision_can_only_be_copied() {
        let entries = entries(&commit("svn:12", 0), true, &Capabilities::all());
        let actions: Vec<_> = entries.iter().map(|e| e.action).collect();
        assert_eq!(actions, [CopyHash, CopyInfo]);
    }

    #[test]
    fn only_a_local_commit_with_a_group_offers_group_commit() {
        let hybrid = Capabilities {
            vcs: "svn",
            ..Capabilities::all()
        };
        let mine = CommitNode {
            message: "[featureA] 入口".to_string(),
            ..commit(ID, 0)
        };
        let label = |c: &CommitNode, caps: &Capabilities| {
            let entries = entries(c, true, caps);
            let entry = entries.into_iter().find(|e| e.action == GroupCommit);
            entry.map(|e| e.label)
        };
        assert_eq!(
            label(&mine, &hybrid).as_deref(),
            Some("按组提交「featureA」…")
        );
        assert_eq!(label(&mine, &Capabilities::all()), None);
        assert_eq!(label(&commit(ID, 0), &hybrid), None);
        let local_only = CommitNode {
            local_only: true,
            ..mine.clone()
        };
        let baseline = CommitNode {
            baseline_rev: Some(3),
            ..mine.clone()
        };
        let mixed = CommitNode {
            baseline_floor: Some(3),
            ..mine
        };
        for c in [local_only, baseline, mixed] {
            assert_eq!(label(&c, &hybrid), None);
        }
    }

    #[test]
    fn only_checkout_of_head_is_greyed_out() {
        let greyed = |is_head| -> Vec<CommitAction> {
            entries(&commit(ID, 0), is_head, &Capabilities::all())
                .into_iter()
                .filter(|e| e.disabled)
                .map(|e| e.action)
                .collect()
        };
        assert_eq!(greyed(true), [Checkout]);
        assert_eq!(greyed(false), []);
    }

    #[test]
    fn what_the_backend_lacks_is_left_out() {
        let svn = Capabilities {
            tags: false,
            cherry_pick: false,
            patches: false,
            ..Capabilities::all()
        };
        assert_eq!(
            actions(false, &svn),
            [NewBranch, Checkout, Revert, CopyHash, CopyInfo]
        );
    }

    #[test]
    fn only_the_three_that_touch_the_working_tree_ask() {
        let c = commit(ID, 0);
        let asking: Vec<CommitAction> = actions(false, &Capabilities::all())
            .into_iter()
            .filter(|a| confirm(*a, &c).is_some())
            .collect();
        assert_eq!(asking, [Checkout, CherryPick, Revert]);
        assert!(confirm(Checkout, &c).is_some_and(|c| c.message.contains("detached")));
        assert!(confirm(Revert, &c).is_some_and(|c| c.title == "Revert d086703"));
    }
}
