//! 工具栏的四个按钮。移植自 `src/engine/toolbarActions.ts`
//! （测试对应 `tests/vitest/toolbarActions.test.ts`）。

use jkk_core::engine::upstream::UpstreamInfo;
use jkk_core::vcs::Capabilities;

use crate::changes::confirm::Confirm;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    Fetch,
    Pull,
    Push,
    Stash,
}

use ToolbarAction::{Fetch, Pull, Push, Stash};

/// 顺序即肌肉记忆，不要改。没有远程能力的仓库只剩 Stash。
pub fn visible(caps: &Capabilities) -> Vec<ToolbarAction> {
    [Fetch, Pull, Push, Stash]
        .into_iter()
        .filter(|a| caps.remotes || *a == Stash)
        .collect()
}

impl ToolbarAction {
    /// 按住 Ctrl 时按钮上的字也不变：一变宽，鼠标下面就换成了别的按钮。
    pub fn label(self) -> &'static str {
        match self {
            Fetch => "Fetch",
            Pull => "Pull",
            Push => "Push",
            Stash => "Stash",
        }
    }

    /// Ctrl+点击 做什么只能从这里发现。
    pub fn tooltip(self) -> &'static str {
        match self {
            Fetch => "从远程取回新提交，不动本地分支\nCtrl+点击：Fetch all，取回所有远程和 tag",
            Pull => "拉取上游的新提交到当前分支\nCtrl+点击：Pull (rebase)，用 rebase 接上上游",
            Push => "推送当前分支到上游\nCtrl+点击：Force push，强制推送，推之前先确认",
            Stash => {
                "收起所有改动，包括新增文件；被 .gitignore 忽略的不收\n\
                 Ctrl+点击：Stash tracked，只收已跟踪文件，新增文件留在磁盘上"
            }
        }
    }

    /// Pull 显示落后几个，Push 显示领先几个。
    pub fn badge(self, ahead: usize, behind: usize) -> Option<String> {
        match self {
            Pull if behind > 0 => Some(format!("↓{behind}")),
            Push if ahead > 0 => Some(format!("↑{ahead}")),
            _ => None,
        }
    }
}

/// 强推是工具栏上唯一可能盖掉远程历史的动作，推之前先问。
pub fn force_push(info: &UpstreamInfo) -> Confirm {
    let branch = &info.branch;
    let (message, warning) = match &info.upstream {
        None => (
            format!("把 {branch} 强制推送到 origin？它还没有上游。"),
            "远程上如果已经有同名分支，它的历史会被本地的覆盖。".to_string(),
        ),
        Some(upstream) if info.behind > 0 => (
            format!("把 {branch} 强制推送到 {upstream}？"),
            format!(
                "远程上有 {} 个提交不在本地的 {branch} 里，推完远程上就没有它们了。\
                 数目按上次 Fetch 时算。",
                info.behind
            ),
        ),
        Some(upstream) => (
            format!("把 {branch} 强制推送到 {upstream}？"),
            "远程的历史会换成本地的。按上次 Fetch 时算，远程没有本地缺的提交。".to_string(),
        ),
    };
    Confirm {
        title: "Force push".to_string(),
        message,
        warning: Some(warning),
        ok: "Force push",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [ToolbarAction; 4] = [Fetch, Pull, Push, Stash];

    fn caps(remotes: bool) -> Capabilities {
        Capabilities {
            vcs: if remotes { "git" } else { "svn" },
            worktrees: remotes,
            tags: remotes,
            remotes,
            pull_requests: remotes,
            cherry_pick: remotes,
            patches: remotes,
        }
    }

    fn up(upstream: Option<&str>, behind: usize) -> UpstreamInfo {
        UpstreamInfo {
            branch: "release/2.0".into(),
            upstream: upstream.map(str::to_string),
            ahead: 1,
            behind,
        }
    }

    #[test]
    fn without_remotes_only_stash_is_left() {
        assert_eq!(visible(&caps(true)), ALL);
        assert_eq!(visible(&caps(false)), [Stash]);
    }

    #[test]
    fn every_tooltip_says_what_ctrl_does() {
        for (action, variant) in [
            (Fetch, "Fetch all"),
            (Pull, "Pull (rebase)"),
            (Push, "Force push"),
            (Stash, "Stash tracked"),
        ] {
            let want = format!("Ctrl+点击：{variant}，");
            assert!(action.tooltip().contains(&want), "{action:?}");
        }
        assert!(Stash.tooltip().contains(".gitignore"));
    }

    #[test]
    fn counts_go_on_the_button_that_clears_them() {
        assert_eq!(Pull.badge(2, 3).as_deref(), Some("↓3"));
        assert_eq!(Push.badge(2, 3).as_deref(), Some("↑2"));
        assert_eq!(Pull.badge(2, 0), None);
        assert_eq!(Push.badge(0, 3), None);
        assert_eq!(Fetch.badge(2, 3), None);
        assert_eq!(Stash.badge(2, 3), None);
    }

    #[test]
    fn force_push_names_the_branch_the_target_and_what_is_lost() {
        let c = force_push(&up(Some("origin/release/2.0"), 2));
        assert!(c.message.contains("release/2.0"), "{}", c.message);
        assert!(c.message.contains("origin/release/2.0"), "{}", c.message);
        assert!(c.warning.is_some_and(|w| w.contains("2 个提交")));
        // 看着没有要丢的，也照样是红字：数目可能是旧的
        for info in [up(Some("origin/release/2.0"), 0), up(None, 0)] {
            let c = force_push(&info);
            assert!(c.message.contains("release/2.0"), "{}", c.message);
            assert!(c.warning.is_some());
        }
    }
}
