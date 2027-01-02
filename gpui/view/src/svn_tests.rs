#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use super::*;
use jkk_core::engine::svn_sync::BaseMapSummary;

pub(super) fn status(verdict: SyncVerdict) -> SyncStatus {
    SyncStatus {
        baseline_rev: 3,
        node_revs: vec![3],
        verdict,
        base: BaseMapSummary {
            floor: 3,
            newer: 0,
            gone: 0,
        },
        head_behind_base: false,
        behind_paths: Vec::new(),
    }
}

fn change(path: &str, author: Option<&str>) -> ExternalChange {
    ExternalChange {
        path: path.into(),
        rev: 9,
        author: author.map(str::to_string),
    }
}

fn advanced() -> SyncStatus {
    status(SyncVerdict::ExternallyAdvanced {
        changed: vec![change("Code/A.cs", Some("alice"))],
        added: vec![change("Code/New.cs", None)],
        removed: vec!["Code/Gone.cs".into()],
    })
}

fn pinned() -> SyncStatus {
    status(SyncVerdict::PinnedReset {
        node_rev: 2,
        baseline_rev: 3,
        external: "Lib/My Code".into(),
    })
}

fn of(status: SyncStatus) -> Option<Banner> {
    let facts = Facts {
        status: Some(status),
        ..Facts::default()
    };
    banner(&facts, 0)
}

fn stopped(flow: Flow, phase: Phase) -> Journal {
    Journal {
        flow,
        phase,
        ..Journal::default()
    }
}

fn unfinished_banner(j: Journal) -> Banner {
    let facts = Facts {
        sync: Sync::Unfinished(Box::new(j)),
        ..Facts::default()
    };
    banner(&facts, 0).unwrap()
}

#[test]
fn nothing_is_said_when_in_step_or_not_checked_yet() {
    assert_eq!(banner(&Facts::default(), 0), None);
    assert_eq!(of(status(SyncVerdict::InSync)), None);
}

#[test]
fn a_branch_behind_the_baseline_is_told_to_follow() {
    let mut s = status(SyncVerdict::InSync);
    s.head_behind_base = true;
    let b = of(s).unwrap();
    assert_eq!(b.tone, Tone::Warn);
    assert!(b.title.contains("落后") && b.todo.contains("跟进"));
    // 真正的失同步有自己的说法，不被「落后」盖掉
    let mut s = advanced();
    s.head_behind_base = true;
    assert!(of(s).unwrap().title.contains("3 个文件"));
}

#[test]
fn new_content_lists_path_revision_and_author() {
    let b = of(advanced()).unwrap();
    assert!(b.title.contains("3 个文件"));
    assert_eq!(
        b.files,
        [
            "Code/A.cs  r9  alice",
            "Code/New.cs  r9（新增）",
            "Code/Gone.cs（工作副本里已没有）"
        ]
    );
}

#[test]
fn a_locked_working_copy_is_quiet_and_names_what_is_locked() {
    let locked = |dirs: &[&str]| {
        let dirs = dirs.iter().map(|d| d.to_string()).collect();
        of(status(SyncVerdict::WcLocked { dirs })).unwrap()
    };
    let b = locked(&["Code"]);
    assert_eq!(b.tone, Tone::Quiet);
    assert!(b.detail.contains("（Code）") && b.detail.contains("该目录"));
    let root = locked(&["."]).detail;
    assert!(root.contains("整个工作副本") && root.contains("根目录"));
    let many: Vec<String> = (0..23).map(|i| format!("D{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let text = locked(&many).detail;
    assert!(text.contains("等 23 个目录") && !text.contains("D10"));
}

#[test]
fn a_pinned_external_gets_a_command_not_a_rebuild() {
    let b = of(pinned()).unwrap();
    assert_eq!(b.command.as_deref(), Some("svn update \"Lib/My Code\""));
    assert!(!b.todo.contains("重建"));
}

#[test]
fn going_back_before_the_baseline_is_dangerous() {
    let b = of(status(SyncVerdict::Diverged {
        node_rev: 2,
        baseline_rev: 3,
    }))
    .unwrap();
    assert_eq!(b.tone, Tone::Danger);
    assert!(b.detail.contains("r2") && b.detail.contains("r3"));
}

#[test]
fn old_line_endings_come_first_unless_an_external_is_pinned() {
    let with = |s: SyncStatus| {
        let facts = Facts {
            status: Some(s),
            old_eol: true,
            ..Facts::default()
        };
        banner(&facts, 0).unwrap().title
    };
    assert!(with(status(SyncVerdict::InSync)).contains("行尾"));
    assert!(with(advanced()).contains("行尾"));
    // 这时重建会把旧内容录成新的
    assert!(!with(pinned()).contains("行尾"));
}

#[test]
fn a_missing_baseline_is_said_until_there_is_a_verdict() {
    let mut facts = Facts {
        baseline_missing: true,
        ..Facts::default()
    };
    assert!(banner(&facts, 0).unwrap().title.contains("svn/base"));
    facts.status = Some(status(SyncVerdict::InSync));
    assert_eq!(banner(&facts, 0), None);
}

#[test]
fn a_failed_check_is_said_only_without_an_older_verdict() {
    let mut facts = Facts {
        problem: Some("svn 不在 PATH".into()),
        ..Facts::default()
    };
    let b = banner(&facts, 0).unwrap();
    assert_eq!(b.tone, Tone::Quiet);
    assert!(b.detail.contains("svn 不在 PATH"));
    facts.status = Some(status(SyncVerdict::InSync));
    assert_eq!(banner(&facts, 0), None);
}

#[test]
fn an_unsettled_sync_hides_every_other_banner() {
    let holder = |opid: &str| LockHolder {
        pid: 42,
        started_at: 100,
        opid: opid.into(),
    };
    let with = |sync| {
        let facts = Facts {
            sync,
            status: Some(advanced()),
            baseline_missing: true,
            old_eol: true,
            ..Facts::default()
        };
        banner(&facts, 100 + 180).unwrap()
    };
    let b = with(Sync::Running(Some(holder("sync-1"))));
    assert!(b.title.contains("正在进行"));
    assert!(b.detail.contains("42") && b.detail.contains("3 分钟"));
    // 重建基线说成同步的话，用户会以为是残留而关掉应用
    let rebuild = with(Sync::Running(Some(holder("baseline-1"))));
    assert!(rebuild.title.contains("重建基线"));
    assert!(with(Sync::Running(None)).detail.contains("读不到"));
    let b = with(Sync::Unreadable("坏了".into()));
    assert_eq!(b.tone, Tone::Danger);
    assert!(b.detail.contains("坏了"));
    let j = stopped(Flow::SyncIn, Phase::Stashed);
    assert!(with(Sync::Unfinished(Box::new(j))).detail.contains("stash"));
}

#[test]
fn a_stopped_flow_says_which_one_and_where_the_changes_are() {
    for (flow, phase, title, detail) in [
        (Flow::SyncIn, Phase::Stashed, "上次更新", "没丢"),
        (Flow::SyncIn, Phase::Rebase, "上次更新", "冲突"),
        (Flow::FollowManual, Phase::Rebase, "手动跟进", "冲突"),
        (Flow::Follow, Phase::FollowPublishing, "上次跟进", "没动"),
        (Flow::GroupCommit, Phase::GroupWriting, "按组提交", "不要改"),
    ] {
        let b = unfinished_banner(stopped(flow, phase));
        assert!(b.title.contains(title), "{flow:?}: {}", b.title);
        assert!(b.detail.contains(detail), "{flow:?}: {}", b.detail);
        assert!(b.actions.iter().any(|(a, _)| *a == Action::Continue));
        assert!(!b.todo.contains("正式版"));
    }
    // 退回途中不能说「基线已经更新」
    let mut j = stopped(Flow::SyncIn, Phase::ApplyingStash);
    assert!(unfinished_banner(j.clone()).detail.contains("已经更新"));
    j.rolling_back = true;
    assert!(!unfinished_banner(j).detail.contains("已经更新"));
}

#[test]
fn a_phase_of_another_flow_is_named_instead_of_left_blank() {
    for flow in [
        Flow::SyncIn,
        Flow::SyncOut,
        Flow::Follow,
        Flow::FollowManual,
        Flow::GroupCommit,
    ] {
        let wrong = match flow {
            Flow::SyncOut => Phase::Stashed,
            _ => Phase::PostCommit,
        };
        let b = unfinished_banner(stopped(flow, wrong));
        let name = match wrong {
            Phase::Stashed => "stashed",
            _ => "post-commit",
        };
        assert!(b.detail.contains(name), "{flow:?}: {}", b.detail);
    }
}

#[test]
fn a_stopped_delivery_says_whether_it_went_through() {
    let title = |phase| unfinished_banner(stopped(Flow::SyncOut, phase)).title;
    // 只有旧版会收尾，要说清是哪一版
    let b = unfinished_banner(stopped(Flow::SyncOut, Phase::PostCommit));
    assert!(b.todo.contains("0.12.0"), "{}", b.todo);
    for phase in [Phase::Prepare, Phase::CheckedOut, Phase::SvnStaged] {
        assert!(title(phase).contains("还没提交"));
    }
    // 旧记录没有 revision、没有分支名
    assert_eq!(title(Phase::PostCommit), "交付已提交，还差收尾");
    let mut j = stopped(Flow::SyncOut, Phase::RestoringBranch);
    j.committed_rev = Some(12);
    j.orig_branch = Some("work".into());
    let b = unfinished_banner(j);
    assert_eq!(b.title, "交付已提交（r12），本地补丁还没放回");
    assert!(b.detail.contains("work 的改动已经在 SVN 上"));
    let mut j = stopped(Flow::SyncOut, Phase::Committing);
    j.expected_start_rev = Some(11);
    j.commit_message = Some("fix".into());
    let b = unfinished_banner(j);
    assert!(b.title.contains("未知") && b.detail.contains("从 r12 起"));
    assert!(b.detail.contains("「fix」"));
}

fn asks(staged: &[&str], s: &SyncStatus) -> Option<String> {
    let staged: Vec<String> = staged.iter().map(|p| p.to_string()).collect();
    before_commit(&staged, s).map(|c| c.message)
}

#[test]
fn committing_what_svn_brought_in_is_asked_about() {
    let text = asks(&["Code/A.cs", "Code/Mine.cs", "Code/Gone.cs"], &advanced()).unwrap();
    assert!(text.contains("Code/A.cs") && text.contains("Code/Gone.cs"));
    assert!(!text.contains("Mine.cs"));
    // Windows：大小写、反斜杠
    assert!(asks(&["code\\new.CS"], &advanced()).is_some());
}

#[test]
fn committing_only_my_own_files_is_not_interrupted() {
    assert_eq!(asks(&["Code/Mine.cs"], &advanced()), None);
    assert_eq!(asks(&[], &advanced()), None);
    assert_eq!(asks(&["Code/A.cs"], &status(SyncVerdict::InSync)), None);
}

#[test]
fn files_the_branch_is_behind_on_are_asked_about_too() {
    let mut s = status(SyncVerdict::InSync);
    s.behind_paths = vec!["Code/Old.cs".into()];
    assert_eq!(asks(&["Code/Old.cs"], &s), None);
    s.head_behind_base = true;
    assert!(asks(&["Code/Old.cs"], &s).is_some());
    assert_eq!(asks(&["Code/Mine.cs"], &s), None);
    // SVN 又有新内容，而暂存的只在落后的那份清单里
    let both = SyncStatus {
        head_behind_base: true,
        behind_paths: s.behind_paths,
        ..advanced()
    };
    assert!(asks(&["Code/Old.cs"], &both).is_some());
}

#[test]
fn a_long_list_is_cut_with_a_count() {
    let paths: Vec<String> = (0..40).map(|i| format!("Code/F{i}.cs")).collect();
    let mut s = status(SyncVerdict::InSync);
    s.head_behind_base = true;
    s.behind_paths = paths.clone();
    let message = before_commit(&paths, &s).unwrap().message;
    assert!(message.contains("还有 28 个"));
}
