//! 提交框的判断：能不能提交、按 Enter 做什么、说明怎么拼、换仓库时草稿放哪。
//! 移植自 `src/engine/conflicts.ts` 的 `commitGate`、`commitActions.ts` 的 `buildCommitMessage`
//! 和 `commitKeys.ts`。

use std::collections::HashMap;

use jkk_core::engine::path::normalize;
use jkk_core::vcs::RepoKind;

/// 仓库里与提交有关的事实。
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    pub kind: RepoKind,
    /// `jkk_core::engine::repo::state` 的结果
    pub state: &'a str,
    /// Unstaged 里的冲突文件数
    pub conflicts: usize,
    /// Staged 里的文件数
    pub staged: usize,
    /// HEAD 是否已有提交。空仓库、orphan 分支上为 false
    pub has_head: bool,
    /// HEAD 就是 SVN 基线里的提交，不是用户自己的
    pub on_baseline: bool,
}

/// 修改基线提交，SVN 的内容就被记成用户自己的，分支也和基线脱节。
pub const NO_AMEND_BASELINE: &str = "上一个提交是 SVN 基线，不能修改，取消勾选后再提交";

/// 提交按钮的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    /// 按钮文字
    pub label: String,
    /// 有值时按钮与 Ctrl+Enter 都不可用，这句话写在界面上
    pub blocked: Option<String>,
    /// 可以提交，但需要额外说明
    pub note: Option<String>,
}

/// 不当普通 git 仓库用：照它的内容签出，会拿不知道哪来的版本盖掉 SVN 工作副本。
pub const FOREIGN_GIT: &str = "这里有 .svn，也有 .git，但没有 jkk 的配置。.git 可能是别的工具建的，也可能是上次初始化中途断了留下的，jkk 不会动它。确认里面没有要留的东西后，把 .git 移走再打开，就能重新初始化";

/// 有 jkk 的配置，却一个提交都没有：建库先写配置，后录基线。
pub const HALF_SET_UP: &str = "上次初始化没有做完，.git 里还没有任何提交。如果另一个 jkk 正在给它建库，等它做完。不是的话，把 .git 移走再打开，就能重新初始化；有被改名成 .gitignore.jkk-disabled 的，先改回原名";

/// 这个窗口里能不能提交这类仓库。真正提交之前还要再查一次：界面上的可能是旧的。
pub fn refuse_kind(kind: RepoKind) -> Option<&'static str> {
    match kind {
        RepoKind::Git | RepoKind::SvnHybrid => None,
        RepoKind::SvnUninitialized => {
            Some("这个 SVN 工作副本还没有初始化，不能提交。重新打开它，按提示初始化")
        }
        RepoKind::SvnSuspicious => Some(FOREIGN_GIT),
    }
}

/// 提交一次就能收尾的操作：（操作名，按钮文字）。
/// rebase 与一次处理多个提交的收尾都是 `--continue`，不在此列。
fn finished_by_commit(state: &str) -> Option<(&'static str, &'static str)> {
    match state {
        "merge" => Some(("merge", "提交合并")),
        "cherry-pick" => Some(("cherry-pick", "提交 cherry-pick")),
        "revert" => Some(("revert", "提交 revert")),
        _ => None,
    }
}

pub fn commit_gate(facts: Facts, amend: bool) -> Gate {
    let finishing = finished_by_commit(facts.state);
    let label = finishing.map_or("提交", |(_, label)| label).to_string();
    let no_amend = match facts.state {
        "cherry-pick-sequence" => Some("cherry-pick"),
        "revert-sequence" => Some("revert"),
        _ => finishing.map(|(name, _)| name),
    };
    let blocked = if let Some(why) = refuse_kind(facts.kind) {
        Some(why.to_string())
    } else if facts.conflicts > 0 {
        Some(format!(
            "还有 {} 个冲突文件未解决，解决并暂存之后才能提交",
            facts.conflicts
        ))
    } else if amend && !facts.has_head {
        Some("还没有提交，没有可以修改的提交，取消勾选后再提交".to_string())
    } else if amend && facts.on_baseline {
        Some(NO_AMEND_BASELINE.to_string())
    } else {
        no_amend
            .filter(|_| amend)
            .map(|name| format!("{name} 进行中不能修改上一个提交，取消勾选后再提交"))
    };
    let note = match finishing {
        Some((name, _)) if facts.staged == 0 && blocked.is_none() => Some(if name == "merge" {
            "已暂存为空也可以提交：合并提交记下的是「这两条历史已经合到一起」。".to_string()
        } else {
            format!("结果与当前 HEAD 相同，提交会记一个没有改动的 {name} 提交。")
        }),
        // 只提示不拦：列表不显示类型变化，`rebase -r` 的合并也允许为空，数出 0 不等于没东西可提交
        None if facts.staged == 0 && !amend && blocked.is_none() => {
            Some("已暂存里没有文件，先暂存要提交的改动".to_string())
        }
        _ => None,
    };
    Gate {
        label,
        blocked,
        note,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Subject,
    Description,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterAction {
    Commit,
    FocusDescription,
    /// 交给输入框自己处理
    Nothing,
}

/// 输入框里按了 Enter。组字时的 Enter 到不了这里：系统报的是 `VK_PROCESSKEY`。
pub fn enter_action(field: Field, ctrl: bool, shift: bool, can_commit: bool) -> EnterAction {
    match (ctrl, field) {
        (true, _) if can_commit => EnterAction::Commit,
        (true, _) => EnterAction::Nothing,
        (false, Field::Subject) if !shift => EnterAction::FocusDescription,
        _ => EnterAction::Nothing,
    }
}

/// 提交框里写着的内容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub subject: String,
    pub description: String,
    pub amend: bool,
    /// 仅本地，不交付。没动过这个勾时为 None：修改已经带标记的提交，标记跟着留下
    pub local_only: Option<bool>,
}

impl Draft {
    /// 最终的提交说明；标题为空时没有。
    pub fn message(&self) -> Option<String> {
        let subject = self.subject.trim();
        if subject.is_empty() {
            return None;
        }
        // 从别处粘贴来的可能是 Windows 换行，原样存进提交里会带着 \r
        let body = self.description.replace("\r\n", "\n");
        Some(match body.trim() {
            "" => subject.to_string(),
            body => format!("{subject}\n\n{body}"),
        })
    }

    /// 提交成功之后留下什么。等结果时又改过的说明是新写的，不清。
    /// 两个勾不重置，与正式版一致：连着提交几个本地补丁是常事。
    pub fn after_commit(self, sent: &Draft) -> Draft {
        if (&self.subject, &self.description) == (&sent.subject, &sent.description) {
            Draft {
                amend: self.amend,
                local_only: self.local_only,
                ..Draft::default()
            }
        } else {
            self
        }
    }
}

/// 没打开着的仓库的草稿。换仓库时各归各的，既不串过去也不丢。
#[derive(Debug, Default)]
pub struct Drafts(HashMap<String, Draft>);

impl Drafts {
    pub fn put(&mut self, repo: &str, draft: Draft) {
        self.0.insert(normalize(repo), draft);
    }

    pub fn take(&mut self, repo: &str) -> Draft {
        self.0.remove(&normalize(repo)).unwrap_or_default()
    }

    /// 仓库换走之后，它的那次提交才成功。
    pub fn committed(&mut self, repo: &str, sent: &Draft) {
        let kept = self.take(repo).after_commit(sent);
        self.put(repo, kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(state: &str, conflicts: usize, staged: usize) -> Facts<'_> {
        Facts {
            kind: RepoKind::Git,
            state,
            conflicts,
            staged,
            has_head: true,
            on_baseline: false,
        }
    }

    fn blocked(facts: Facts, amend: bool) -> Option<String> {
        commit_gate(facts, amend).blocked
    }

    fn open(label: &str, note: Option<&str>) -> Gate {
        Gate {
            label: label.to_string(),
            blocked: None,
            note: note.map(str::to_string),
        }
    }

    #[test]
    fn unresolved_conflicts_hold_the_commit_in_any_state() {
        for state in ["merge", "normal", "cherry-pick-sequence"] {
            assert_eq!(
                blocked(facts(state, 2, 0), false).as_deref(),
                Some("还有 2 个冲突文件未解决，解决并暂存之后才能提交"),
                "{state}"
            );
        }
        // 冲突优先于 Amend 说
        assert!(blocked(facts("merge", 2, 0), true).is_some_and(|b| b.contains("冲突")));
    }

    #[test]
    fn finishing_an_operation_renames_the_button_and_allows_an_empty_index() {
        assert_eq!(
            commit_gate(facts("merge", 0, 3), false),
            open("提交合并", None)
        );
        assert_eq!(
            commit_gate(facts("merge", 0, 0), false),
            open(
                "提交合并",
                Some("已暂存为空也可以提交：合并提交记下的是「这两条历史已经合到一起」。")
            )
        );
        assert_eq!(
            commit_gate(facts("cherry-pick", 0, 0), false),
            open(
                "提交 cherry-pick",
                Some("结果与当前 HEAD 相同，提交会记一个没有改动的 cherry-pick 提交。")
            )
        );
        assert_eq!(
            commit_gate(facts("revert", 0, 1), false),
            open("提交 revert", None)
        );
        // 收尾是 --continue 的不改按钮
        for state in ["rebase", "cherry-pick-sequence", "revert-sequence"] {
            assert_eq!(
                commit_gate(facts(state, 0, 1), false),
                open("提交", None),
                "{state}"
            );
        }
    }

    #[test]
    fn nothing_staged_is_pointed_out_but_not_refused() {
        for state in ["normal", "rebase", "am", "cherry-pick-sequence"] {
            assert_eq!(
                commit_gate(facts(state, 0, 0), false),
                open("提交", Some("已暂存里没有文件，先暂存要提交的改动")),
                "{state}"
            );
        }
        // 只改上一个提交的说明
        assert_eq!(commit_gate(facts("normal", 0, 0), true), open("提交", None));
    }

    #[test]
    fn amend_is_refused_where_it_would_rewrite_the_wrong_commit() {
        for (state, name) in [
            ("merge", "merge"),
            ("cherry-pick", "cherry-pick"),
            ("cherry-pick-sequence", "cherry-pick"),
            ("revert-sequence", "revert"),
        ] {
            assert_eq!(
                blocked(facts(state, 0, 1), true),
                Some(format!("{name} 进行中不能修改上一个提交，取消勾选后再提交"))
            );
        }
        // 停在 edit 上改提交正是 rebase 的用法
        assert_eq!(blocked(facts("rebase", 0, 0), true), None);
        let unborn = Facts {
            has_head: false,
            ..facts("normal", 0, 1)
        };
        assert_eq!(
            blocked(unborn, true).as_deref(),
            Some("还没有提交，没有可以修改的提交，取消勾选后再提交")
        );
        assert_eq!(blocked(unborn, false), None, "首次提交照常");
    }

    #[test]
    fn a_baseline_commit_cannot_be_amended() {
        let fresh = Facts {
            kind: RepoKind::SvnHybrid,
            on_baseline: true,
            ..facts("normal", 0, 1)
        };
        assert_eq!(blocked(fresh, true).as_deref(), Some(NO_AMEND_BASELINE));
        assert_eq!(blocked(fresh, false), None, "在基线上接着提交是正常用法");
    }

    #[test]
    fn an_svn_working_copy_must_be_set_up_before_committing() {
        let hybrid = Facts {
            kind: RepoKind::SvnHybrid,
            ..facts("normal", 0, 1)
        };
        assert_eq!(blocked(hybrid, false), None);
        for kind in [RepoKind::SvnSuspicious, RepoKind::SvnUninitialized] {
            let svn = Facts {
                kind,
                ..facts("normal", 0, 1)
            };
            assert!(blocked(svn, false).is_some_and(|b| b.contains("初始化")));
        }
    }

    #[test]
    fn enter_moves_on_and_only_ctrl_enter_commits() {
        use EnterAction::*;
        use Field::*;
        assert_eq!(enter_action(Subject, false, false, true), FocusDescription);
        // 光标移动没有前置条件
        assert_eq!(enter_action(Subject, false, false, false), FocusDescription);
        assert_eq!(enter_action(Subject, false, true, true), Nothing);
        assert_eq!(enter_action(Description, false, false, true), Nothing);
        for field in [Subject, Description] {
            assert_eq!(enter_action(field, true, false, true), Commit);
            assert_eq!(enter_action(field, true, false, false), Nothing);
        }
    }

    fn draft(subject: &str, description: &str) -> Draft {
        Draft {
            subject: subject.to_string(),
            description: description.to_string(),
            amend: false,
            local_only: None,
        }
    }

    #[test]
    fn the_message_is_subject_blank_line_body() {
        assert_eq!(draft(" s ", "").message().as_deref(), Some("s"));
        assert_eq!(draft("s", " \n").message().as_deref(), Some("s"));
        assert_eq!(draft("s", "a\n\n").message().as_deref(), Some("s\n\na"));
        assert_eq!(draft("s", "a\r\nb").message().as_deref(), Some("s\n\na\nb"));
        assert_eq!(draft(" ", "body").message(), None);
    }

    #[test]
    fn a_commit_clears_only_what_it_sent() {
        let sent = draft("s", "d");
        assert_eq!(sent.clone().after_commit(&sent), Draft::default());
        let edited = draft("s", "d, 又加了一句");
        assert_eq!(edited.clone().after_commit(&sent), edited);
        let amending = Draft {
            amend: true,
            ..sent.clone()
        };
        let left = amending.after_commit(&sent);
        assert_eq!((left.subject.as_str(), left.amend), ("", true));
    }

    #[test]
    fn each_repo_keeps_its_own_draft() {
        let mut drafts = Drafts::default();
        drafts.put("C:\\work\\a", draft("a 的说明", ""));
        assert_eq!(drafts.take("C:/work/b"), Draft::default());
        assert_eq!(drafts.take("C:/work/a/"), draft("a 的说明", ""));
        // 提交途中切走：成功后那份草稿作废，否则切回来会照着再提交一次
        drafts.put("C:/work/a", draft("s", "d"));
        drafts.committed("C:\\work\\a", &draft("s", "d"));
        assert_eq!(drafts.take("C:/work/a"), Draft::default());
    }
}
