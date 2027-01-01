//! TortoiseSVN 客户端钩子：挂着没有、挂的是谁、怎么说。移植自 `src/engine/tsvnHooks.ts`。
//!
//! 多一种正式版没有的情况：换界面期间两份 jkk 并存，钩子指向另一份时照样能用，不算失效。

use std::path::Path;

use jkk_core::engine::tsvn_hooks::{judge_health, without_ours, HookEntry, HookHealth};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hooked {
    No,
    /// 指向这一份 jkk。`block`：提交前拦截本地补丁
    Here {
        block: bool,
    },
    /// 完整地指向另一份 jkk，而且那份程序还在
    Elsewhere {
        exe: String,
        block: bool,
    },
    /// 不完整，或者指向的程序没了。TortoiseSVN 提交时会报错
    Broken(Vec<String>),
}

/// 命令行里引号括起的程序。
fn program(command: &str) -> Option<&str> {
    command.strip_prefix('"')?.split('"').next()
}

/// `roots`：该挂钩子的工作副本根；`exists`：程序还在不在。
pub fn judge(
    entries: &[HookEntry],
    roots: &[String],
    exe: &Path,
    repo: &str,
    exists: impl Fn(&str) -> bool,
) -> Hooked {
    // 一个工作副本根都没有时，登记着也不算数
    if roots.is_empty() {
        return Hooked::No;
    }
    let reasons = match judge_health(entries, roots, exe, repo) {
        HookHealth::NotRegistered => return Hooked::No,
        HookHealth::Healthy { block_leaks } => return Hooked::Here { block: block_leaks },
        HookHealth::Stale { reasons } => reasons,
    };
    let others = without_ours(entries, repo);
    let mut mine = entries.iter().filter(|e| !others.contains(e));
    let first = mine.next().and_then(|e| program(&e.command));
    if let Some(other) = first.filter(|p| exists(p)) {
        // 全都指向它、一条不缺，才算完好
        let same = mine.all(|e| program(&e.command) == Some(other));
        let health = judge_health(entries, roots, Path::new(other), repo);
        if let (true, HookHealth::Healthy { block_leaks }) = (same, health) {
            return Hooked::Elsewhere {
                exe: other.to_string(),
                block: block_leaks,
            };
        }
    }
    Hooked::Broken(reasons)
}

impl Hooked {
    pub fn label(&self) -> String {
        let with = |block: &bool| {
            if *block {
                "（提交前拦截本地补丁）"
            } else {
                ""
            }
        };
        match self {
            Hooked::No => "未注册".to_string(),
            Hooked::Here { block } => format!("已注册{}", with(block)),
            Hooked::Elsewhere { block, .. } => format!("已注册到另一份 jkk{}", with(block)),
            Hooked::Broken(reasons) => format!("已失效：{}", reasons.join("；")),
        }
    }

    /// 框打开时，「提交前拦截」该不该勾着。
    pub fn blocks(&self) -> bool {
        match self {
            Hooked::Here { block } | Hooked::Elsewhere { block, .. } => *block,
            Hooked::No | Hooked::Broken(_) => true,
        }
    }

    /// 要在顶部提醒时说什么：标题和一句话。
    pub fn warning(&self) -> Option<(String, String)> {
        let Hooked::Broken(reasons) = self else {
            return None;
        };
        let why = reasons.first().map_or("", String::as_str);
        Some((
            "TortoiseSVN 钩子已失效".to_string(),
            format!("TortoiseSVN 提交时可能报错，重新注册或者撤销。{why}"),
        ))
    }
}

/// 这是不是开发构建：删掉那个目录之后，TortoiseSVN 提交会报钩子错误。
pub fn is_dev_build(exe: &str) -> bool {
    let p = exe.replace('/', "\\").to_lowercase();
    ["\\target\\debug\\", "\\target\\release\\", "worktrees\\"]
        .iter()
        .any(|part| p.contains(part))
}

/// 不拦截时不写 `check_commit`，那一类上别人的钩子也就不挡路。
pub fn to_write(entries: &[HookEntry], block: bool) -> Vec<HookEntry> {
    let keep = |e: &&HookEntry| block || e.kind != "check_commit";
    entries.iter().filter(keep).cloned().collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

    use super::*;
    use jkk_core::engine::tsvn_hooks::desired_entries;

    const REPO: &str = "C:\\work\\wc";
    const HERE: &str = "D:\\new\\jkk-gpui.exe";
    const THERE: &str = "D:\\old\\app.exe";

    fn roots() -> Vec<String> {
        vec![REPO.to_string()]
    }

    fn entries(exe: &str, block: bool) -> Vec<HookEntry> {
        desired_entries(&roots(), Path::new(exe), REPO, block)
    }

    fn of(list: &[HookEntry], exists: bool) -> Hooked {
        judge(list, &roots(), Path::new(HERE), REPO, |_| exists)
    }

    #[test]
    fn hooks_of_this_program_and_of_nobody() {
        assert_eq!(of(&[], true), Hooked::No);
        assert_eq!(of(&entries(HERE, true), true), Hooked::Here { block: true });
        assert_eq!(
            of(&entries(HERE, false), true),
            Hooked::Here { block: false }
        );
        // 别的仓库的不算
        let other = desired_entries(&roots(), Path::new(HERE), "C:\\else", true);
        assert_eq!(of(&other, true), Hooked::No);
        let none = judge(&entries(HERE, true), &[], Path::new(HERE), REPO, |_| true);
        assert_eq!(none, Hooked::No);
    }

    /// 正式版挂的：那份程序还在，TortoiseSVN 不会报错，不该说失效。
    #[test]
    fn hooks_of_the_other_jkk_still_work() {
        let there = of(&entries(THERE, true), true);
        let Hooked::Elsewhere { exe, block: true } = &there else {
            panic!("{there:?}");
        };
        assert_eq!(exe, THERE);
        assert_eq!(there.warning(), None);
    }

    #[test]
    fn hooks_that_would_fail_are_broken() {
        let gone = of(&entries(THERE, true), false);
        assert!(gone.warning().unwrap().1.contains(THERE));
        let mut part = entries(THERE, true);
        part.pop();
        assert!(matches!(of(&part, true), Hooked::Broken(_)));
        let mut mixed = entries(THERE, true);
        mixed[0].command = mixed[0].command.replace(THERE, "D:\\third\\app.exe");
        assert!(matches!(of(&mixed, true), Hooked::Broken(_)));
    }

    #[test]
    fn development_builds_are_recognized() {
        for exe in [
            "C:\\src\\jkk\\gpui\\target\\debug\\jkk-gpui.exe",
            "C:/src/jkk/.claude/worktrees/x/app.exe",
        ] {
            assert!(is_dev_build(exe), "{exe}");
        }
        assert!(!is_dev_build("C:\\Program Files\\jkk\\jkk.exe"));
    }

    #[test]
    fn without_blocking_nothing_is_written_for_check_commit() {
        let all = entries(HERE, true);
        assert_eq!(to_write(&all, true).len(), all.len());
        let kept = to_write(&all, false);
        assert_eq!(kept.len(), all.len() - 1);
        assert!(!kept.iter().any(|e| e.kind == "check_commit"));
    }
}
