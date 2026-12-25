//! 删除分支：这次到底动哪些东西、按什么顺序、确认框怎么说。
//! 移植自 `src/engine/deleteBranchTargets.ts` 与 `deleteBranchNote.ts`。

use jkk_core::engine::branch::DeleteInfo;
use jkk_core::engine::github::PullRequest;
use jkk_core::vcs::Capabilities;

/// 远程上的一条分支。远程名自己可以带斜杠，所以不拼成一个字符串。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranch {
    pub remote: String,
    pub branch: String,
}

/// 用户在确认框里的选择，加上探测的结论。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Choice {
    pub also_remote: bool,
    pub also_worktree: bool,
    /// 远程明确答了「没有这条分支」。没问过、问不到都是 false
    pub remote_gone: bool,
    /// 引擎说过这个 worktree 有改动或已损坏，用户看过说明又点了一次
    pub force_worktree: bool,
}

/// 这一次真正要动的东西。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Targets {
    pub remote: Option<RemoteBranch>,
    pub worktree: Option<String>,
    /// 只在 `worktree` 有值时可能为 true
    pub force_worktree: bool,
    /// 远程上已经没有的那条：全部删完之后清掉它在本地的过期跟踪 ref
    pub stale_remote: Option<RemoteBranch>,
}

/// 确认框里的远程那条。这个仓库不管远程，或没有同名的远程分支时为 None。
pub fn remote_of(caps: &Capabilities, info: &DeleteInfo) -> Option<RemoteBranch> {
    if !caps.remotes {
        return None;
    }
    Some(RemoteBranch {
        remote: info.remote.clone()?,
        branch: info.remote_branch.clone()?,
    })
}

/// 动手的目标只在这里算，不看勾选框画没画、灰没灰。
pub fn targets(caps: &Capabilities, info: &DeleteInfo, choice: Choice) -> Targets {
    let there = remote_of(caps, info);
    let wanted = choice.also_remote && !choice.remote_gone && !info.remote_protected;
    let worktree = info
        .worktree
        .as_ref()
        .filter(|_| caps.worktrees && choice.also_worktree)
        .map(|w| w.path.clone());
    Targets {
        remote: there.clone().filter(|_| wanted),
        force_worktree: worktree.is_some() && choice.force_worktree,
        worktree,
        stale_remote: there.filter(|_| choice.remote_gone),
    }
}

/// 做完就回不了头的步骤，重试时不能再做一遍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Worktree,
    Remote,
}

/// 每一步真正的动作。
pub trait Steps<E> {
    /// 只问能不能删，不删任何东西
    fn check_remote(&mut self, remote: &RemoteBranch) -> Result<(), E>;
    fn delete_worktree(&mut self, path: &str, force: bool) -> Result<(), E>;
    fn delete_remote(&mut self, remote: &RemoteBranch) -> Result<(), E>;
    fn delete_local(&mut self) -> Result<(), E>;
    /// 顺手的清理，失败自己记日志
    fn forget_gone_remote(&mut self, remote: &RemoteBranch);
}

/// 按 worktree → 远程 → 本地分支的顺序删，哪一步失败就停在哪。返回做完的步骤和结果。
///
/// - worktree 最常被拒（里面有改动），排第一：失败时别的都还没动。
/// - 本地分支排最后：被 worktree 检出着时 git 不让删；远程失败时本地的还在，可以重试。
/// - 两样都要删时先问远程让不让删：worktree 删了回不来，不能删完才发现远程那步被拒。
pub fn run<E>(targets: &Targets, steps: &mut impl Steps<E>) -> (Vec<Step>, Result<(), E>) {
    let mut done = Vec::new();
    let result = run_steps(targets, steps, &mut done);
    (done, result)
}

fn run_steps<E>(
    targets: &Targets,
    steps: &mut impl Steps<E>,
    done: &mut Vec<Step>,
) -> Result<(), E> {
    if let (Some(_), Some(remote)) = (&targets.worktree, &targets.remote) {
        steps.check_remote(remote)?;
    }
    if let Some(path) = &targets.worktree {
        steps.delete_worktree(path, targets.force_worktree)?;
        done.push(Step::Worktree);
    }
    if let Some(remote) = &targets.remote {
        steps.delete_remote(remote)?;
        done.push(Step::Remote);
    }
    steps.delete_local()?;
    if let Some(remote) = &targets.stale_remote {
        steps.forget_gone_remote(remote);
    }
    Ok(())
}

/// 去掉已经做完的步骤：重试时不再做，界面上也不再给。
///
/// 不靠重读来判断：远程那条删掉之后，重读会找到别的远程上的同名分支，
/// 勾还在，照着重试就删了一条用户没选过的分支。
pub fn without_completed(info: &DeleteInfo, done: &[Step]) -> DeleteInfo {
    let mut info = info.clone();
    if done.contains(&Step::Worktree) {
        info.worktree = None;
    }
    if done.contains(&Step::Remote) {
        info.upstream = None;
        info.remote = None;
        info.remote_branch = None;
        info.remote_protected = false;
    }
    info
}

/// 重读之后两个勾该是什么样。`old` 是上一次读到的，第一次读时为 None。
pub fn picks_after(
    caps: &Capabilities,
    old: Option<&DeleteInfo>,
    new: &DeleteInfo,
    (remote, worktree): (bool, bool),
) -> (bool, bool) {
    let same_remote = old.is_some_and(|o| remote_of(caps, o) == remote_of(caps, new));
    let path = |i: &DeleteInfo| i.worktree.as_ref().map(|w| w.path.clone());
    let worktree = if old.is_some_and(|o| path(o) == path(new)) {
        worktree
    } else {
        // git 不让删被检出着的分支，不勾就一定失败，所以默认勾上
        caps.worktrees && new.worktree.is_some()
    };
    // 勾是对着原来那条远程分支打的，换了一条就不算
    (remote && same_remote, worktree)
}

/// 这条分支上已合并、带合并点的 PR，编号大的在前。引擎只试前几个，最近的最可能是。
pub fn merged_prs_of<'a>(prs: &'a [PullRequest], branch: &str) -> Vec<&'a PullRequest> {
    let mut found: Vec<&PullRequest> = prs
        .iter()
        .filter(|p| {
            !branch.is_empty()
                && p.state == "MERGED"
                && p.head_ref_name == branch
                && !p.head_ref_oid.is_empty()
        })
        .collect();
    found.sort_by_key(|p| std::cmp::Reverse(p.number));
    found
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// 会丢东西，用红字
    pub danger: bool,
    pub text: String,
}

/// 「有 N 个提交不在 X 上」那一行。都在时为 None。
pub fn unmerged_note(info: &DeleteInfo, prs: &[PullRequest]) -> Option<Note> {
    if info.unmerged == 0 {
        return None;
    }
    let lead = format!(
        "该分支有 {} 个提交不在 {} 上",
        info.unmerged, info.compared_to
    );
    let (danger, text) = if !info.content_merged {
        (true, format!("{lead}，删除后只能靠 reflog 找回。"))
    } else if let Some(via) = &info.merged_via {
        let short: String = via.chars().take(7).collect();
        let pr = prs
            .iter()
            .find(|p| p.head_ref_oid.eq_ignore_ascii_case(via));
        let place = match pr {
            Some(p) => format!(
                "已合并的 PR #{} 里（合并的是 {short}，比本地分支新）",
                p.number
            ),
            None => format!("已合并 PR 的合并点 {short} 里（比本地分支新）"),
        };
        // 内容实际进了哪里，不一定是报数用的那个
        let into = info.merged_into.as_deref().unwrap_or(&info.compared_to);
        (
            false,
            format!("{lead}，但都包含在{place}，改动已经进了 {into}，删掉不会丢东西。"),
        )
    } else {
        (
            false,
            format!(
                "{lead}，但改动已经进去了（squash 或 rebase 合并后的正常现象），删掉不会丢东西。"
            ),
        )
    };
    Some(Note { danger, text })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refs::prs::tests::pr;
    use jkk_core::engine::branch::WorktreeTarget;

    const PR_HEAD: &str = "93e3d222de3626f1f95b6e5de682b6cc22c48278";

    fn info() -> DeleteInfo {
        DeleteInfo {
            upstream: Some("origin/feat/x".into()),
            remote: Some("origin".into()),
            remote_branch: Some("feat/x".into()),
            remote_protected: false,
            unmerged: 0,
            compared_to: "main".into(),
            content_merged: false,
            merged_via: None,
            merged_into: None,
            worktree: Some(WorktreeTarget {
                name: "feat-x".into(),
                path: "C:/wt/feat-x".into(),
            }),
        }
    }

    fn origin() -> RemoteBranch {
        RemoteBranch {
            remote: "origin".into(),
            branch: "feat/x".into(),
        }
    }

    const BOTH: Choice = Choice {
        also_remote: true,
        also_worktree: true,
        remote_gone: false,
        force_worktree: false,
    };

    fn caps(remotes: bool, worktrees: bool) -> Capabilities {
        Capabilities {
            remotes,
            worktrees,
            ..Capabilities::all()
        }
    }

    #[test]
    fn both_boxes_checked_target_both() {
        let t = targets(&Capabilities::all(), &info(), BOTH);
        assert_eq!(t.remote, Some(origin()));
        assert_eq!(t.worktree.as_deref(), Some("C:/wt/feat-x"));
        assert_eq!((t.force_worktree, t.stale_remote), (false, None));
    }

    #[test]
    fn nothing_the_backend_lacks_is_ever_targeted() {
        assert_eq!(
            targets(&caps(false, false), &info(), BOTH),
            Targets::default()
        );
        assert_eq!(targets(&caps(true, false), &info(), BOTH).worktree, None);
        assert_eq!(targets(&caps(false, true), &info(), BOTH).remote, None);
        let gone = Choice {
            remote_gone: true,
            ..BOTH
        };
        assert_eq!(
            targets(&caps(false, false), &info(), gone).stale_remote,
            None
        );
    }

    #[test]
    fn unchecked_protected_or_half_known_remotes_are_not_targeted() {
        let all = Capabilities::all();
        assert_eq!(
            targets(&all, &info(), Choice::default()),
            Targets::default()
        );
        let mut protected = info();
        protected.remote_protected = true;
        assert_eq!(targets(&all, &protected, BOTH).remote, None);
        let mut half = info();
        half.remote_branch = None;
        half.worktree = None;
        assert_eq!(targets(&all, &half, BOTH), Targets::default());
    }

    #[test]
    fn a_remote_that_is_already_gone_is_only_tidied_up() {
        let gone = Choice {
            remote_gone: true,
            ..BOTH
        };
        let t = targets(&Capabilities::all(), &info(), gone);
        assert_eq!((t.remote, t.stale_remote), (None, Some(origin())));
    }

    #[test]
    fn force_only_goes_with_a_worktree() {
        let all = Capabilities::all();
        let forced = Choice {
            force_worktree: true,
            ..BOTH
        };
        assert!(targets(&all, &info(), forced).force_worktree);
        let kept = Choice {
            also_worktree: false,
            ..forced
        };
        assert!(!targets(&all, &info(), kept).force_worktree);
        assert!(!targets(&caps(true, false), &info(), forced).force_worktree);
    }

    #[derive(Default)]
    struct Log {
        calls: Vec<String>,
        fail: &'static str,
    }

    impl Log {
        fn step(&mut self, name: &str) -> Result<(), String> {
            self.calls.push(name.to_string());
            if name == self.fail {
                Err(name.to_string())
            } else {
                Ok(())
            }
        }
    }

    impl Steps<String> for Log {
        fn check_remote(&mut self, _: &RemoteBranch) -> Result<(), String> {
            self.step("check")
        }
        fn delete_worktree(&mut self, _: &str, force: bool) -> Result<(), String> {
            self.step(if force { "worktree!" } else { "worktree" })
        }
        fn delete_remote(&mut self, _: &RemoteBranch) -> Result<(), String> {
            self.step("remote")
        }
        fn delete_local(&mut self) -> Result<(), String> {
            self.step("local")
        }
        fn forget_gone_remote(&mut self, _: &RemoteBranch) {
            let _ = self.step("forget");
        }
    }

    fn ran(targets: &Targets, fail: &'static str) -> (String, Vec<Step>, bool) {
        let mut log = Log {
            fail,
            ..Log::default()
        };
        let (done, result) = run(targets, &mut log);
        (log.calls.join(" "), done, result.is_ok())
    }

    #[test]
    fn order_is_check_worktree_remote_local() {
        let both = targets(&Capabilities::all(), &info(), BOTH);
        let steps = vec![Step::Worktree, Step::Remote];
        assert_eq!(
            ran(&both, ""),
            ("check worktree remote local".into(), steps, true)
        );
        // 只有一样时不必先问：远程那步自己会拦
        let remote = Targets {
            worktree: None,
            ..both.clone()
        };
        assert_eq!(ran(&remote, "").0, "remote local");
        let tree = Targets {
            remote: None,
            force_worktree: true,
            ..both
        };
        assert_eq!(ran(&tree, "").0, "worktree! local");
        assert_eq!(ran(&Targets::default(), "").0, "local");
    }

    #[test]
    fn a_failed_step_stops_the_rest_and_reports_what_is_already_gone() {
        let both = targets(&Capabilities::all(), &info(), BOTH);
        assert_eq!(ran(&both, "check"), ("check".into(), vec![], false));
        assert_eq!(
            ran(&both, "worktree"),
            ("check worktree".into(), vec![], false)
        );
        let (calls, done, ok) = ran(&both, "remote");
        assert_eq!(
            (calls.as_str(), done, ok),
            ("check worktree remote", vec![Step::Worktree], false)
        );
        let (_, done, ok) = ran(&both, "local");
        assert_eq!((done, ok), (vec![Step::Worktree, Step::Remote], false));
    }

    #[test]
    fn tidying_up_comes_last_and_never_fails_the_delete() {
        let stale = Targets {
            stale_remote: Some(origin()),
            ..Targets::default()
        };
        assert_eq!(ran(&stale, "forget"), ("local forget".into(), vec![], true));
        assert_eq!(ran(&stale, "local").0, "local");
    }

    #[test]
    fn a_retry_only_does_what_is_left() {
        let all = Capabilities::all();
        let left = without_completed(&info(), &[Step::Worktree]);
        let t = targets(&all, &left, BOTH);
        assert_eq!((t.remote, t.worktree), (Some(origin()), None));
        let left = without_completed(&info(), &[Step::Remote]);
        assert_eq!(left.upstream, None);
        let t = targets(&all, &left, BOTH);
        assert_eq!(
            (t.remote, t.worktree.is_some(), t.stale_remote),
            (None, true, None)
        );
        let left = without_completed(&info(), &[Step::Worktree, Step::Remote]);
        assert_eq!(targets(&all, &left, BOTH), Targets::default());
    }

    #[test]
    fn rereading_never_ticks_something_the_user_did_not_choose() {
        let caps = Capabilities::all();
        let old = info();
        let after = |new: &DeleteInfo, picks| picks_after(&caps, Some(&old), new, picks);
        assert_eq!(
            picks_after(&caps, None, &old, (false, false)),
            (false, true)
        );
        // 要删的还是那两样：用户怎么选的就怎么留
        assert_eq!(after(&old, (true, false)), (true, false));
        assert_eq!(after(&old, (false, true)), (false, true));
        // origin 上那条被 prune 掉，重读找到了 fork 上的同名分支
        let fork = DeleteInfo {
            upstream: Some("fork/feat/x".into()),
            remote: Some("fork".into()),
            ..info()
        };
        assert_eq!(after(&fork, (true, false)), (false, false));
        // 换了一个 worktree 检出它，按新的给默认值
        let moved = DeleteInfo {
            worktree: Some(WorktreeTarget {
                name: "other".into(),
                path: "C:/wt/other".into(),
            }),
            ..info()
        };
        assert_eq!(after(&moved, (true, false)), (true, true));
        let none = DeleteInfo {
            worktree: None,
            ..info()
        };
        assert_eq!(after(&none, (true, true)), (true, false));
    }

    #[test]
    fn merged_prs_are_exact_and_newest_first() {
        let merged = |n, branch: &str| PullRequest {
            state: "MERGED".into(),
            ..pr(n, branch)
        };
        let prs = [
            merged(5, "a"),
            merged(9, "a"),
            pr(10, "a"),
            merged(8, "A"),
            PullRequest {
                head_ref_oid: String::new(),
                ..merged(7, "a")
            },
        ];
        let numbers: Vec<u64> = merged_prs_of(&prs, "a").iter().map(|p| p.number).collect();
        assert_eq!(numbers, [9, 5]);
        assert!(merged_prs_of(&[merged(1, "")], "").is_empty());
    }

    fn note(change: impl Fn(&mut DeleteInfo), prs: &[PullRequest]) -> Note {
        let mut i = info();
        i.unmerged = 13;
        change(&mut i);
        unmerged_note(&i, prs).unwrap_or(Note {
            danger: false,
            text: String::new(),
        })
    }

    #[test]
    fn only_really_lost_commits_are_a_warning() {
        assert_eq!(unmerged_note(&info(), &[]), None);
        let lost = note(|_| {}, &[]);
        assert!(lost.danger && lost.text.contains("13 个提交不在 main 上"));
        assert!(lost.text.contains("reflog"));
        let squashed = note(|i| i.content_merged = true, &[]);
        assert!(!squashed.danger && !squashed.text.contains("reflog"));
    }

    #[test]
    fn a_merge_point_names_the_pr_and_where_it_really_went() {
        let through = |i: &mut DeleteInfo| {
            i.content_merged = true;
            i.merged_via = Some(PR_HEAD.to_uppercase());
            i.merged_into = Some("feat/a".into());
        };
        let of = PullRequest {
            head_ref_oid: PR_HEAD.into(),
            ..pr(321, "x")
        };
        let known = note(through, &[of]).text;
        assert!(known.contains("PR #321") && known.contains("进了 feat/a"));
        let unknown = note(through, &[]).text;
        assert!(unknown.contains("93E3D22") && !unknown.contains('#'));
    }
}
