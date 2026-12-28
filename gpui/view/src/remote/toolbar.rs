//! 工具栏的四个按钮。移植自 `src/engine/toolbarActions.ts`
//! （测试对应 `tests/vitest/toolbarActions.test.ts`）。

use jkk_core::engine::refs::RefPointer;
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

    /// 命令窗口里的名字：Ctrl+点击 的做法单独成一条，要写全。
    pub fn full_label(self, ctrl: bool) -> &'static str {
        match (self, ctrl) {
            (_, false) => self.label(),
            (Fetch, true) => "Fetch all",
            (Pull, true) => "Pull (rebase)",
            (Push, true) => "Force push…",
            (Stash, true) => "Stash tracked",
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

/// 现在该点哪个：先把别人的拿下来，再推自己的。操作停在半路时哪个都不该点。
pub fn next(ahead: usize, behind: usize, halfway: bool) -> Option<ToolbarAction> {
    match (behind, ahead) {
        _ if halfway => None,
        (1.., _) => Some(Pull),
        (0, 1..) => Some(Push),
        _ => None,
    }
}

/// 仓库头上分支名下面的一句：和远端差多少。
pub fn sync_note(branch: Option<&RefPointer>, caps: &Capabilities) -> String {
    let Some(r) = branch else {
        return "不在任何分支上".to_string();
    };
    if !caps.remotes {
        return "SVN 工作副本".to_string();
    }
    if r.gone_upstream.is_some() {
        return "上游分支已删除".to_string();
    }
    match (r.behind.unwrap_or(0), r.ahead.unwrap_or(0)) {
        _ if r.ahead.is_none() => "还没有上游".to_string(),
        (0, 0) => "和上游一致".to_string(),
        (0, up) => format!("{up} 个待推送"),
        (down, 0) => format!("{down} 个待拉取"),
        (down, up) => format!("{down} 个待拉取，{up} 个待推送"),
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
    use crate::sidebar::link::tests::pointer;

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
    fn the_next_step_is_pull_before_push() {
        assert_eq!(next(2, 3, false), Some(Pull));
        assert_eq!(next(2, 0, false), Some(Push));
        assert_eq!(next(0, 0, false), None);
        assert_eq!(next(2, 3, true), None);
    }

    #[test]
    fn the_note_tells_no_upstream_from_up_to_date() {
        let note = |ahead, behind, gone: Option<&str>| {
            let mut r = pointer("refs/heads/main", "c1", "branch");
            (r.ahead, r.behind) = (ahead, behind);
            r.gone_upstream = gone.map(str::to_string);
            sync_note(Some(&r), &caps(true))
        };
        assert_eq!(note(None, None, None), "还没有上游");
        assert_eq!(note(Some(0), Some(0), None), "和上游一致");
        assert_eq!(note(Some(2), Some(3), None), "3 个待拉取，2 个待推送");
        assert_eq!(note(None, None, Some("refs/remotes/o/x")), "上游分支已删除");
        assert_eq!(sync_note(None, &caps(true)), "不在任何分支上");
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
