#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
//! 跟进、更新、冲突的文案和按钮。

use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::svn_conflict::{ResolveChoice, SvnConflict};
use jkk_core::engine::svn_follow::{
    AutoConflict, AutoConflictFile, ConflictDetail, DiskVerdict, DriftRange, FollowOutcome,
    FollowReport, HeldBack, OverlapFile, RedrawReason,
};
use jkk_core::engine::svn_journal::{Flow, Journal, LastError, Phase};
use jkk_core::engine::svn_sync::{BaseMapSummary, ExternalChange, SyncStatus, SyncVerdict};
use jkk_core::engine::svn_sync_in::{SyncInOutcome, WipWhere};

use super::auto::{Auto, Scene, Skip};
use super::conflicts::{conflict_sheet, How, Resolve};
use super::follow::{conflict, report};
use super::sheet::Pick;
use super::update::{ask_abort, ask_continue, outcome};
use super::{banner, Action, Banner, Facts, Stranded, Sync, Tone};

fn change(path: &str) -> ExternalChange {
    ExternalChange {
        path: path.into(),
        rev: 9,
        author: Some("alice".into()),
    }
}

fn status(changed: &[&str]) -> SyncStatus {
    SyncStatus {
        baseline_rev: 3,
        node_revs: vec![3],
        verdict: SyncVerdict::ExternallyAdvanced {
            changed: changed.iter().map(|p| change(p)).collect(),
            added: Vec::new(),
            removed: Vec::new(),
        },
        base: BaseMapSummary {
            floor: 3,
            newer: 0,
            gone: 0,
        },
        head_behind_base: false,
        behind_paths: Vec::new(),
    }
}

fn scene(changed: &[&str]) -> Scene {
    Scene::of(Some("h"), &status(changed)).unwrap()
}

fn verified() -> FollowReport {
    FollowReport {
        new_floor: 9,
        verified: true,
        changes: vec![change("Code/A.cs")],
        ..FollowReport::default()
    }
}

#[test]
fn a_smooth_follow_needs_no_attention() {
    let s = report(&verified(), false);
    assert!(!s.attention);
    assert_eq!(s.title, "跟进完成");
    let text = s.sheet.unwrap().plain();
    assert!(text.contains("r9") && text.contains("Code/A.cs") && text.contains("alice"));
    assert!(text.contains("工作区里的文件没有改动"));
}

#[test]
fn a_branch_that_differs_from_disk_comes_first_and_can_be_compared() {
    let r = FollowReport {
        drift: vec!["Code/A.cs".into()],
        drift_range: Some(DriftRange {
            from: "base".into(),
            to: "tip".into(),
        }),
        overlap: vec![OverlapFile {
            path: "Code/A.cs".into(),
            commits: vec!["1a2b3c4 mine".into()],
            matches_disk: false,
        }],
        moved_branches: vec!["other".into()],
        ..verified()
    };
    let s = report(&r, false);
    assert!(s.attention && s.title.contains("1 项"));
    let sheet = s.sheet.unwrap();
    let text = sheet.plain();
    let at = |what: &str| text.find(what).unwrap();
    assert!(at("分支与磁盘对不上") < at("跟进的文件"));
    assert!(text.contains("改过它的提交：1a2b3c4 mine"));
    // 同一个文件不再在「都改过」里说第二遍
    assert!(!text.contains("提交与 SVN 都改过、和磁盘不一致"));
    let target = sheet.lines.iter().flat_map(|l| &l.picks).next();
    let Some(Pick::Compare(DiffTarget::Range { from, to, .. })) = target else {
        panic!("没有对比");
    };
    assert_eq!((from.as_str(), to.as_str()), ("base", "tip"));
}

#[test]
fn an_unverified_baseline_is_said_even_without_files() {
    let r = FollowReport {
        verified: false,
        ..verified()
    };
    let s = report(&r, false);
    assert!(s.attention && s.sheet.unwrap().plain().contains("没向服务器核对"));
}

#[test]
fn a_long_report_is_cut_with_a_count() {
    let paths: Vec<String> = (0..450).map(|i| format!("Code/F{i}.cs")).collect();
    let r = FollowReport {
        changes: paths.iter().map(|p| change(p)).collect(),
        ..verified()
    };
    let text = report(&r, false).sheet.unwrap().plain();
    assert!(text.contains("还有 250 个") && !text.contains("F300.cs"));
}

fn needs_manual(disk: DiskVerdict, disk_ready: bool, stale_disk: bool) -> FollowOutcome {
    FollowOutcome::NeedsManual {
        at: "1a2b3c4d5e".into(),
        files: vec!["Code/A.cs".into()],
        baseline_published: true,
        leaks: Vec::new(),
        acknowledged_leaks: Vec::new(),
        stale_disk,
        snapshot: Vec::new(),
        details: vec![ConflictDetail {
            path: "Code/A.cs".into(),
            svn_rev: Some(9),
            svn_author: Some("alice".into()),
            svn_removed: false,
            preview: Some("theirs\nmine".into()),
            disk: Some(disk),
            commit: None,
        }],
        base: "base".into(),
        disk_ready,
        commit_subjects: Default::default(),
        redraw: None,
    }
}

#[test]
fn a_redrawn_conflict_says_why_first() {
    let mut o = needs_manual(DiskVerdict::Usable, true, false);
    let text = |o: &FollowOutcome| conflict(o).unwrap().sheet.plain();
    assert!(!text(&o).contains("打开这个框之后"));
    if let FollowOutcome::NeedsManual { redraw, .. } = &mut o {
        *redraw = Some(RedrawReason::SvnAdvanced);
    }
    assert!(text(&o).starts_with(
        "打开这个框之后 SVN 又有新提交，已按新版本重新检查。分支还没动，请再点一次。"
    ));
}

#[test]
fn a_conflict_offers_the_disk_only_when_every_file_can_use_it() {
    let c = conflict(&needs_manual(DiskVerdict::Usable, true, false)).unwrap();
    let choice = c.disk.unwrap();
    assert_eq!((choice.files.len(), choice.base.as_str()), (1, "base"));
    assert!(choice.same_as_svn.is_empty());
    let text = c.sheet.plain();
    assert!(text.contains("r9 alice") && text.contains("theirs"));
    assert!(!text.contains("Unity"));

    // 磁盘上就是 SVN 的版本：提交里的改动会没有，必须说
    let c = conflict(&needs_manual(DiskVerdict::SameAsSvn, true, false)).unwrap();
    assert_eq!(c.disk.unwrap().same_as_svn, ["Code/A.cs"]);
    assert!(c.sheet.plain().contains("改动会去掉"));

    let refused = DiskVerdict::Refused {
        reason: "还有冲突标记".into(),
    };
    let c = conflict(&needs_manual(refused, false, false)).unwrap();
    assert!(c.disk.is_none());
    let text = c.sheet.plain();
    assert!(text.contains("还有冲突标记") && text.contains("会写工作区"));
}

#[test]
fn stale_files_on_disk_only_leave_the_manual_way() {
    let c = conflict(&needs_manual(DiskVerdict::Usable, true, true)).unwrap();
    assert!(c.disk.is_none());
    assert!(c.sheet.plain().contains("等于回退"));
}

#[test]
fn a_scene_is_tried_once_until_something_changes() {
    let mut auto = Auto::default();
    let a = scene(&["Code/A.cs"]);
    assert!(auto.begin(&a));
    assert_eq!(auto.skipped("svn_follow_conflict", "撞上了", None), None);
    assert!(!auto.begin(&a));
    assert_eq!(auto.skip_for(&a).unwrap().message, "撞上了");
    // 切回窗口也不重试：冲突不会自己消失
    auto.look_again();
    assert!(!auto.begin(&a));
    let b = scene(&["Code/A.cs", "Code/B.cs"]);
    assert_eq!(auto.skip_for(&b), None);
    assert!(auto.begin(&b));
}

#[test]
fn files_being_written_are_retried_a_few_times() {
    let mut auto = Auto::default();
    let a = scene(&["Code/A.cs"]);
    let code = "svn_record_files_changed";
    for _ in 0..2 {
        assert!(auto.begin(&a));
        assert!(auto.skipped(code, "在变", None).is_some());
        auto.retry();
    }
    assert!(auto.begin(&a));
    assert_eq!(auto.skipped(code, "在变", None), None);
    assert!(auto.skip_for(&a).unwrap().message.contains("3 次"));
    assert!(!auto.begin(&a));
    // 用户离开过再回来：可能已经写完了
    auto.look_again();
    assert!(auto.begin(&a));
}

#[test]
fn files_left_behind_on_purpose_are_not_tried_again() {
    let held = vec![HeldBack {
        path: "Code/A.cs".into(),
        reason: "有没提交的改动".into(),
    }];
    let mut auto = Auto::default();
    auto.done(held.clone());
    let only = scene(&["Code/A.cs"]);
    assert!(!auto.begin(&only));
    assert!(auto
        .skip_for(&only)
        .unwrap()
        .message
        .contains("有没提交的改动"));
    assert!(!auto.begin(&only));
    // 同一个文件，但提交改过了：原因可能没有了
    let amended = Scene::of(Some("h2"), &status(&["Code/A.cs"])).unwrap();
    assert!(auto.begin(&amended));
    auto.done(held);
    assert!(auto.begin(&scene(&["Code/A.cs", "Code/B.cs"])));
}

#[test]
fn the_banner_tells_why_it_was_not_followed() {
    let file = AutoConflictFile {
        path: "Code/A.cs".into(),
        rev: Some(9),
        author: Some("alice".into()),
        svn_removed: false,
        mine_rev: Some(7),
    };
    let facts = Facts {
        status: Some(status(&["Code/A.cs"])),
        skip: Some(Skip {
            message: "冲突".into(),
            conflict: Some(AutoConflict {
                files: vec![file],
                lagging: false,
            }),
        }),
        ..Facts::default()
    };
    let b = banner(&facts, 0).unwrap();
    assert!(b.todo.contains("没有自动跟进"));
    assert!(b.detail.contains("r9  alice（你自己在 r7 也提交过它）"));
    assert_eq!(b.actions[0].0, Action::Follow);
}

fn stopped(phase: Phase, stranded: Option<Stranded>) -> Banner {
    let j = Journal {
        flow: Flow::SyncIn,
        phase,
        orig_branch: Some("work".into()),
        ..Journal::default()
    };
    let facts = Facts {
        sync: Sync::Unfinished(Box::new(j)),
        stranded,
        ..Facts::default()
    };
    banner(&facts, 0).unwrap()
}

fn text_conflict() -> SvnConflict {
    SvnConflict {
        path: "Art/note.txt".into(),
        text: true,
        resolvable: true,
        mergeable: true,
        stops_update: true,
        props: false,
        tree: false,
        dir: false,
        git_managed: false,
        tree_detail: None,
    }
}

#[test]
fn an_update_stopped_on_the_server_version_says_the_work_is_safe() {
    let b = stopped(
        Phase::Stashed,
        Some(Stranded {
            wip: WipWhere {
                on_baseline: true,
                commits: Some(2),
                stash_files: Some(3),
            },
            conflicts: Some(vec![text_conflict()]),
            edited: vec!["Code/A.cs".into()],
        }),
    );
    assert_eq!(b.tone, Tone::Danger);
    // 不展开也会以为改动丢了
    assert!(b.open);
    assert!(b.detail.contains("2 个提交") && b.detail.contains("3 个没提交的文件"));
    assert!(b.detail.contains("Code/A.cs"));
    assert!(b.files[0].contains("Art/note.txt"));
    let actions: Vec<_> = b.actions.iter().map(|(a, _)| *a).collect();
    assert_eq!(actions, [Action::Continue, Action::Abort]);
}

#[test]
fn another_cause_is_told_next_to_the_conflicts() {
    let banner_for = |code: &str| {
        let j = Journal {
            flow: Flow::SyncIn,
            phase: Phase::Stashed,
            last_error: Some(LastError {
                code: code.into(),
                message: "Code/A.cs 正被占用".into(),
                at: 0,
            }),
            ..Journal::default()
        };
        let facts = Facts {
            sync: Sync::Unfinished(Box::new(j)),
            stranded: Some(Stranded {
                wip: WipWhere {
                    on_baseline: true,
                    commits: None,
                    stash_files: None,
                },
                conflicts: Some(vec![text_conflict()]),
                edited: Vec::new(),
            }),
            ..Facts::default()
        };
        banner(&facts, 0).unwrap()
    };
    let b = banner_for("sync_in_files_in_use");
    assert!(b.detail.contains("正被占用") && b.todo.contains("冲突"));
    assert!(b.todo.contains("失败原因"));
    // 说的就是下面列着的冲突，不重复
    assert!(!banner_for("sync_in_update_conflict")
        .detail
        .contains("正被占用"));
}

#[test]
fn a_record_from_before_anything_happened_can_only_be_cleared() {
    let b = stopped(Phase::Start, None);
    assert_eq!(b.actions, [(Action::Abort, "清除这条记录".to_string())]);
}

#[test]
fn abandoning_warns_about_what_stays_updated() {
    let j = |flow, phase| Journal {
        flow,
        phase,
        ..Journal::default()
    };
    assert!(ask_abort(&j(Flow::SyncIn, Phase::Stashed))
        .message
        .contains("不会退回"));
    // 按钮上写的就是「我已解决」，不再问一遍
    assert!(ask_continue(&j(Flow::SyncIn, Phase::Rebase)).is_none());
    assert!(ask_continue(&j(Flow::FollowManual, Phase::ApplyingStash)).is_some());
}

#[test]
fn only_a_lost_stage_is_mentioned_after_an_update() {
    let done = SyncInOutcome::Done { new_rev: 9 };
    let s = outcome(&done, false, &[]);
    assert!(s.title.contains("r9") && s.sheet.is_none());
    let s = outcome(&done, false, &["Code/A.cs".into()]);
    assert!(s.sheet.unwrap().plain().contains("Code/A.cs"));
    let kept = SyncInOutcome::Released {
        stash_oid: "1a2b3c4d5e".into(),
        rolled_back: true,
    };
    let s = outcome(&kept, true, &[]);
    assert!(s.attention && s.sheet.unwrap().plain().contains("1a2b3c4"));
}

#[test]
fn taking_one_side_of_an_svn_conflict_is_asked_about() {
    let c = text_conflict();
    let sheet = conflict_sheet(std::slice::from_ref(&c));
    let picks = sheet.lines.iter().map(|l| l.picks.len()).max();
    assert_eq!(picks, Some(4));
    let ask = |how| {
        Resolve {
            conflict: c.clone(),
            how,
        }
        .ask()
    };
    let lost = ask(How::Choose(ResolveChoice::Theirs)).unwrap();
    assert!(lost.warning.unwrap().contains("不能撤销"));
    assert!(ask(How::Choose(ResolveChoice::Merged)).is_none());
    assert!(ask(How::Merge).is_none());
    // 别处才能解的不给按钮
    let tree = SvnConflict {
        tree: true,
        resolvable: false,
        ..text_conflict()
    };
    let sheet = conflict_sheet(&[tree]);
    assert!(sheet.plain().contains("TortoiseSVN"));
    assert!(sheet.lines.iter().all(|l| l.picks.is_empty()));
}

#[test]
fn my_svn_user_is_asked_when_unknown_or_when_a_stage_is_in_doubt() {
    let ask = |r: &FollowReport| report(r, false).sheet.unwrap().ask_user.unwrap();
    let plain = ask(&verified());
    assert!(plain.needed(None) && !plain.needed(Some("alice")));

    let mut doubt = verified();
    doubt.stage.uncertain = vec!["Code/A.cs".into()];
    assert!(ask(&doubt).needed(Some("alice")));
}
