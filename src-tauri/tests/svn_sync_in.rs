#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! `sync_in` 编排（spec §7.3）。全部在临时 fixture 上跑：wc1 是「你」，wc2 是同事。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_baseline::parse_trailer;
use app_lib::engine::svn_baseline::{create_baseline_commit, TempIndex, Trailer};
use app_lib::engine::svn_basemap::read_base_map;
use app_lib::engine::svn_config::read_config;
use app_lib::engine::svn_init::record_server_tree_into;
use app_lib::engine::svn_journal::{self, Phase};
use app_lib::engine::svn_journal::{Flow, Journal, KeptFile};
use app_lib::engine::svn_lock;
use app_lib::engine::svn_preflight::run_preflight;
use app_lib::engine::svn_sync::{check_sync, SyncVerdict};
use app_lib::engine::svn_sync_check::preview_sync_in;
use app_lib::engine::svn_sync_in::{abort_sync, continue_sync, stranded_edits};
use app_lib::engine::svn_sync_in::{run_sync_in, SyncInExpect, SyncInOutcome};
use app_lib::engine::svn_sync_stash::{drop_wip, stash_wip};
use svn_fixtures::{hybrid_with_colleague, SvnFixture};

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args).unwrap().trim().to_string()
}
fn read(fx: &SvnFixture, rel: &str) -> String {
    std::fs::read_to_string(fx.wc().join(rel)).unwrap()
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    std::fs::write(fx.wc().join(rel), s).unwrap();
}
fn commit(fx: &SvnFixture, msg: &str) {
    git(fx, &["commit", "-qam", msg]);
}
fn baseline_rev(fx: &SvnFixture) -> u64 {
    parse_trailer(&git(fx, &["log", "-1", "--format=%B", "svn/base"]))
        .unwrap()
        .rev
}
fn expect(fx: &SvnFixture) -> SyncInExpect {
    let p = preview_sync_in(&fx.wc_str()).unwrap();
    SyncInExpect {
        orig_branch: p.orig_branch,
        orig_head: p.orig_head,
        baseline_oid: p.baseline_oid,
    }
}
fn sync(fx: &SvnFixture) -> SyncInOutcome {
    run_sync_in(&fx.wc_str(), &expect(fx)).unwrap()
}
fn phase(fx: &SvnFixture) -> Option<Phase> {
    svn_journal::read(&fx.wc_str()).unwrap().map(|j| j.phase)
}
/// SVN 看来这个文件没有本地修改：磁盘就是它记的那个 revision 的内容。
fn assert_svn_clean(fx: &SvnFixture, rel: &str) {
    let st = app_lib::engine::svn_cli::run_svn(&fx.wc_str(), &["status", rel]).unwrap();
    assert!(st.trim().is_empty(), "{rel} 在 SVN 看来被改过：{st}");
}
fn our_stashes(fx: &SvnFixture) -> usize {
    git(fx, &["stash", "list"])
        .lines()
        .filter(|l| l.contains("mygitclient-sync:"))
        .count()
}

#[test]
fn a_plain_update_advances_the_baseline_and_replays_the_branch() {
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-local\n");
    commit(&fx, "local");
    let local = git(&fx, &["rev-parse", "HEAD"]);
    write(&fx, "Code/B.cs", "b-wip\n"); // 未提交改动
    write(&fx, "Code/New.cs", "untracked\n"); // 未跟踪的 W-file

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });

    assert_eq!(baseline_rev(&fx), 2);
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n", "服务器的改动到了磁盘上");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n", "WIP 回来了");
    assert_eq!(read(&fx, "Code/New.cs"), "untracked\n");
    assert_eq!(git(&fx, &["rev-list", "--count", "svn/base..work"]), "1");
    assert_ne!(
        git(&fx, &["rev-parse", "HEAD"]),
        local,
        "rebase 之后是新 OID"
    );
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(phase(&fx), None, "S11 删掉 journal");
    assert!(!svn_lock::is_held(&fx.wc_str()), "锁已释放");
    assert_eq!(our_stashes(&fx), 0, "stash 已 drop");
    assert_eq!(
        git(&fx, &["for-each-ref", "refs/mygitclient/"]),
        "",
        "钉住的 ref 已删"
    );
    assert_eq!(
        check_sync(&fx.wc_str()).unwrap().verdict,
        SyncVerdict::InSync,
        "更新之后不能误报失同步（§7.4：S7 必须跟上 revision）"
    );
}

#[test]
fn nothing_new_on_the_server_still_records_a_baseline_commit() {
    // §7.4：「S7 白名单内无变化时也要落 commit」
    let fx = hybrid_with_colleague();
    let before = git(&fx, &["rev-parse", "svn/base"]);
    let tree_before = git(&fx, &["rev-parse", "svn/base^{tree}"]);
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 1 });
    assert_ne!(git(&fx, &["rev-parse", "svn/base"]), before);
    assert_eq!(git(&fx, &["rev-parse", "svn/base^{tree}"]), tree_before);
}

#[test]
fn a_local_only_patch_survives_sync_in() {
    // 必测 #21（§6.7.1）：Local-Only 就是普通 commit，S9 把它一起搬过去
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-patch\n");
    git(&fx, &["commit", "-qam", "debug patch\n\nLocal-Only: true"]);
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(read(&fx, "Code/B.cs"), "b-patch\n");
    assert!(git(&fx, &["log", "-1", "--format=%B", "work"]).contains("Local-Only: true"));
    assert_eq!(git(&fx, &["rev-list", "--count", "svn/base..work"]), "1");
}

#[test]
fn a_linear_round_trip_is_not_reported_as_lost() {
    // 必测 #71（§7.3.2）：本地 a1→one→a1，新基线是 one。rebase 后 A 回到 a1，
    // 第一笔因为变空被 --empty=drop 丢掉，不算错误
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "one\n");
    write(&fx, "Code/A.cs", "one\n");
    commit(&fx, "to one");
    write(&fx, "Code/A.cs", "a1\n");
    commit(&fx, "back");
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(read(&fx, "Code/A.cs"), "a1\n");
    assert_eq!(git(&fx, &["rev-list", "--count", "svn/base..work"]), "1");
}

#[test]
fn a_rebase_conflict_stops_with_the_lock_released() {
    // 必测 #4 / #69 的 S9 部分：冲突是正常出口，锁必须放开（用户要暂存文件）
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a-server\n");
    write(&fx, "Code/A.cs", "a-local\n");
    commit(&fx, "local A");
    write(&fx, "Code/B.cs", "b-wip\n");
    match sync(&fx) {
        SyncInOutcome::RebaseConflict { files } => assert_eq!(files, vec!["Code/A.cs".to_string()]),
        o => panic!("应当是 rebase 冲突：{o:?}"),
    }
    assert_eq!(phase(&fx), Some(Phase::Rebase));
    assert!(!svn_lock::is_held(&fx.wc_str()));
    assert!(fx.wc().join(".git/rebase-merge").exists());
    assert_eq!(baseline_rev(&fx), 2, "基线已推进，冲突发生在它之后");
    assert_eq!(our_stashes(&fx), 1, "WIP 还压着，等 S10");
}

#[test]
fn a_stash_conflict_keeps_the_stash_and_marks_it_applied() {
    // spec §13 S10：「不回滚，stash 与钉住的 ref 都保留不删」
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a-server\n");
    write(&fx, "Code/A.cs", "a-wip\n"); // 未提交
    let oid = match sync(&fx) {
        SyncInOutcome::StashConflict { files, stash_oid } => {
            assert_eq!(files, vec!["Code/A.cs".to_string()]);
            stash_oid
        }
        o => panic!("应当是 stash 冲突：{o:?}"),
    };
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    assert_eq!(j.phase, Phase::ApplyingStash);
    assert!(j.stash_applied, "已经 apply 过，继续时不能再 apply");
    assert_eq!(j.stash_oid.as_deref(), Some(oid.as_str()));
    assert_eq!(our_stashes(&fx), 1);
    assert!(!svn_lock::is_held(&fx.wc_str()));
}

#[test]
fn a_stage_that_differs_from_disk_stays_in_the_stash_after_update() {
    // Review 3 第 1 条：S10 不带 `--index`，暂存区里与磁盘不同的那一份（方案甲）放不回来。
    // 原先照常 drop 并拆钉子，方案甲只剩悬空对象，gc 后消失
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-plan-a\n");
    git(&fx, &["add", "Code/B.cs"]);
    write(&fx, "Code/B.cs", "b-plan-b\n");

    let (new_rev, stash, files) = match sync(&fx) {
        SyncInOutcome::StageLost {
            new_rev,
            stash_oid,
            files,
        } => (new_rev, stash_oid, files),
        o => panic!("应当报暂存没保住：{o:?}"),
    };
    assert_eq!(new_rev, Some(2));
    assert_eq!(files, vec!["Code/B.cs".to_string()]);
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-plan-b\n", "磁盘那一份放回来了");
    let stash = stash.expect("备份留着");
    assert_eq!(our_stashes(&fx), 1, "不 drop");
    assert_eq!(
        git(
            &fx,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/mygitclient/sync/"
            ]
        ),
        stash,
        "钉子也留着"
    );
    assert_eq!(
        git(&fx, &["show", &format!("{stash}^2:Code/B.cs")]),
        "b-plan-a",
        "方案甲取得回来"
    );
    assert_eq!(phase(&fx), None);
    assert!(!svn_lock::is_held(&fx.wc_str()));
}

#[test]
fn a_stage_equal_to_disk_is_dropped_as_before() {
    // 暂存与磁盘一样：内容都在磁盘上，丢的只是「已暂存」的标记（计划 A8 的既有行为），备份照常删
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-staged\n");
    git(&fx, &["add", "Code/B.cs"]);

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(read(&fx, "Code/B.cs"), "b-staged\n");
    assert_eq!(our_stashes(&fx), 0);
    assert_eq!(git(&fx, &["for-each-ref", "refs/mygitclient/"]), "");
}

#[test]
fn untracked_collision_after_update_stops_before_applying() {
    // Review Focus 1 / A3：服务器新增了与 WIP 里未跟踪文件同名的文件
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/N.cs", "server\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    write(&fx, "Code/N.cs", "mine\n");
    match sync(&fx) {
        SyncInOutcome::StashBlocked { collisions, .. } => {
            assert_eq!(collisions, vec!["Code/N.cs".to_string()])
        }
        o => panic!("应当被撞名挡住：{o:?}"),
    }
    assert_eq!(read(&fx, "Code/B.cs"), "b1\n", "一个字节都没 apply");
    assert_eq!(read(&fx, "Code/N.cs"), "server\n");
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    assert_eq!(j.phase, Phase::ApplyingStash);
    assert!(!j.stash_applied);
}

#[test]
fn a_second_sync_while_one_is_running_is_refused() {
    // 必测 #12
    let fx = hybrid_with_colleague();
    let e = expect(&fx);
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let _other = svn_lock::acquire(&fx.wc_str(), "other").unwrap();
    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_progress");
    assert_eq!(phase(&fx), None);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_file_git_does_not_manage_touched_after_the_preview_needs_no_reconfirmation() {
    // 设计 2026-12-05 §5.3：确认之后才出现的「会被碰到的美术文件」原来要重新确认
    // （`sync_in_needs_reconfirm`）。清单去掉之后照常更新，冲突留给冲突列表
    let fx = hybrid_with_colleague();
    let e = expect(&fx);
    write(&fx, "Art/x.psd", "psd-local\n");
    fx.colleague_commits("Art/x.psd", "psd-server\n");
    assert_eq!(
        run_sync_in(&fx.wc_str(), &e).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn a_branch_moved_since_the_preview_is_refused() {
    let fx = hybrid_with_colleague();
    let e = expect(&fx);
    write(&fx, "Code/B.cs", "b-late\n");
    commit(&fx, "committed after preview");
    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed");
    assert_eq!(phase(&fx), None);
}

#[test]
fn a_branch_switched_since_the_preview_is_refused() {
    // PR #49 review 第三轮 #6：预览时在 work 上，确认之前外部切到指向同一提交的 other。
    // origHead 与基线都没变，只比 OID 会放行，重放的就是用户没确认过的 other
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    let e = expect(&fx);
    git(&fx, &["checkout", "-q", "-b", "other"]);
    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(phase(&fx), None, "一个字节都没动");
    assert_eq!(baseline_rev(&fx), 1);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "other");
}

#[test]
fn a_whitelist_inside_a_same_repo_external_updates() {
    // 必测 #49：用户的项目就是这个形态（spec §16.0）。S5 在项目根递归 update 会
    // 连带更新 external；记账单位取 external 那个 WC 的 revision，trailer 的
    // url 取 Repository Root（§6.6.5）
    let fx = svn_fixtures::hybrid_whitelist_in_external();
    fx.colleague_commits("A.cs", "a-server\n");
    write(&fx, "code/New.cs", "wip\n");
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 3 });
    assert_eq!(read(&fx, "code/A.cs"), "a-server\n");
    assert_eq!(read(&fx, "code/New.cs"), "wip\n");
    assert_eq!(
        check_sync(&fx.wc_str()).unwrap().verdict,
        SyncVerdict::InSync
    );
    let t = parse_trailer(&git(&fx, &["log", "-1", "--format=%B", "svn/base"])).unwrap();
    assert!(
        t.url.ends_with("/repo"),
        "trailer 记 Repository Root，不是 external 的 URL：{}",
        t.url
    );
}

#[test]
fn a_tag_named_like_the_branch_does_not_detach_head() {
    // PR #49 review #1（实测）：有同名 tag 时 `symbolic-ref --short HEAD` 给的是
    // `heads/work`，而 `git checkout heads/work` 退出 0 却让 HEAD detached——S8 报错，
    // 之后继续与放弃都认不出分支，WIP 困在 stash 里
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    git(&fx, &["tag", "work"]);
    write(&fx, "Code/B.cs", "b-wip\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(git(&fx, &["symbolic-ref", "HEAD"]), "refs/heads/work");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn continue_after_a_rebase_conflict_with_a_tag_named_like_the_branch() {
    // 同一个根因的另一处：A14 拿 `refs/heads/<origBranch>` 与 rebase 的 head-name 比
    let fx = hybrid_with_colleague();
    git(&fx, &["tag", "work"]);
    rebase_conflict(&fx);
    write(&fx, "Code/A.cs", "a-resolved\n");
    git(&fx, &["add", "Code/A.cs"]);
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(git(&fx, &["symbolic-ref", "HEAD"]), "refs/heads/work");
}

// —— 造现场 ——

/// 同事改了 A.cs；你在 work 上提交过 B.cs，手上还有一份未提交的 B.cs 改动。
fn with_wip(fx: &SvnFixture) {
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(fx, "Code/B.cs", "b-local\n");
    commit(fx, "local");
    write(fx, "Code/B.cs", "b-wip\n");
}

/// 刚走完 S0。
fn s0(fx: &SvnFixture, opid: &str) -> Journal {
    let p = preview_sync_in(&fx.wc_str()).unwrap();
    let j = Journal {
        opid: opid.into(),
        flow: Flow::SyncIn,
        phase: Phase::Start,
        started_at: 1,
        orig_branch: Some(p.orig_branch),
        orig_head: Some(p.orig_head),
        baseline_rev_before: Some(p.baseline_rev),
        baseline_oid_before: Some(p.baseline_oid),
        ..Default::default()
    };
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    j
}

/// 刚走完 S1：WIP 已压栈，phase = stashed。
fn s1(fx: &SvnFixture, opid: &str) -> Journal {
    let mut j = s0(fx, opid);
    stash_wip(&fx.wc_str(), &mut j, &["Code/".to_string()]).unwrap();
    j
}

/// 刚走完 S5：HEAD 在 svn/base、工作副本已更新，phase = capturing-baseline。
fn s5(fx: &SvnFixture, opid: &str) -> Journal {
    let mut j = s1(fx, opid);
    git(fx, &["checkout", "-q", "svn/base"]);
    svn_fixtures::svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    j.phase = Phase::CapturingBaseline;
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    j
}

/// 按 S7 的做法录出新基线 commit（不发布）。
fn built_commit(fx: &SvnFixture, j: &Journal, rev_override: Option<u64>) -> (String, String) {
    let root = fx.wc_str();
    let cfg = read_config(&root).unwrap();
    let pre = run_preflight(&root, &cfg.whitelist).unwrap();
    let (tree, _) =
        record_server_tree_into(&root, &cfg, &pre, &TempIndex::from_head(&root).unwrap()).unwrap();
    let t = Trailer {
        url: pre.repos_root,
        rev: rev_override.unwrap_or(pre.node_rev),
        uuid: pre.uuid,
    };
    let c = create_baseline_commit(&root, &tree, j.baseline_oid_before.as_deref(), &(&t).into())
        .unwrap();
    (tree, c)
}

fn rebase_conflict(fx: &SvnFixture) {
    fx.colleague_commits("Code/A.cs", "a-server\n");
    write(fx, "Code/A.cs", "a-local\n");
    commit(fx, "local A");
    write(fx, "Code/B.cs", "b-wip\n");
    assert!(matches!(sync(fx), SyncInOutcome::RebaseConflict { .. }));
}

// —— start ——

#[test]
fn continue_from_start_just_clears_the_record() {
    let fx = hybrid_with_colleague();
    s0(&fx, "op-s0");
    assert_eq!(continue_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(phase(&fx), None);
}

#[test]
fn abort_from_start_just_clears_the_record() {
    let fx = hybrid_with_colleague();
    s0(&fx, "op-s0a");
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(phase(&fx), None);
}

// —— stashing（必测 #16 的 S1 部分、#32）——

#[test]
fn continue_from_stashing_with_a_landed_push() {
    // 崩在 `git stash push` 之后、写 stashOid 之前：journal 只说 stashing
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let mut j = s0(&fx, "op-landed");
    j.phase = Phase::Stashing;
    j.stash_ref_before = None;
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    git(
        &fx,
        &[
            "stash",
            "push",
            "-u",
            "-m",
            "mygitclient-sync:op-landed",
            "--",
            "Code",
        ],
    );

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(
        read(&fx, "Code/B.cs"),
        "b-wip\n",
        "不静默丢掉那条匿名 stash"
    );
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn abort_from_stashing_that_never_landed_changes_nothing() {
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let mut j = s0(&fx, "op-never");
    j.phase = Phase::Stashing;
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

// —— stashed ——

#[test]
fn continue_from_stashed_on_the_original_branch() {
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    s1(&fx, "op-st1");
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
}

#[test]
fn continue_from_stashed_on_the_baseline_branch() {
    // 崩在 S3 之后
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    s1(&fx, "op-st2");
    git(&fx, &["checkout", "-q", "svn/base"]);
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
}

#[test]
fn continue_from_stashed_refuses_changes_made_after_the_crash() {
    // A11：锁在崩溃后不存在，用户可能已经在工作区里继续改了
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    s1(&fx, "op-st3");
    write(&fx, "Code/A.cs", "edited-after-crash\n");
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap_err().code,
        "sync_in_state_changed"
    );
    assert_eq!(phase(&fx), Some(Phase::Stashed), "记录原样保留");
    assert_eq!(read(&fx, "Code/A.cs"), "edited-after-crash\n");
}

#[test]
fn abort_from_stashed_restores_the_wip() {
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let j = s1(&fx, "op-st4");
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), j.orig_head.unwrap());
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

// —— capturing-baseline ——

#[test]
fn continue_from_capturing_baseline() {
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    s5(&fx, "op-cap");
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(baseline_rev(&fx), 2);
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
}

#[test]
fn abort_after_the_update_keeps_the_server_content_of_files_i_never_touched() {
    // 2026-11-27 现场：S5 已把 A.cs 更新到 r2、基线还没发布。以前（A5）照样 `checkout -f`
    // 回原分支，A.cs 被写回 a1，而 SVN 记的已是 r2——同事的改动变成了「你的本地修改」，
    // 之后的跟进、更新都把它当未提交改动保留，交付时会把同事的提交撤掉。
    // 现在 A.cs 保留服务器内容：你的提交与 WIP 都没碰过它，git 里如实显示「服务器的改动」
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let j = s5(&fx, "op-cap-a");
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), j.orig_head.unwrap());
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n", "服务器内容没被写回旧版");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 1, "基线没发布");
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
    assert!(
        matches!(
            check_sync(&fx.wc_str()).unwrap().verdict,
            SyncVerdict::ExternallyAdvanced { .. }
        ),
        "工作副本已在 r2、基线还是 r1——如实报 SVN 侧有新内容，横幅据此提示跟上"
    );

    // 下次更新：基线跟上 r2，A.cs 这份未提交改动与新基线一致，三方合并自动抵消
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(git(&fx, &["status", "--porcelain", "--", "Code/A.cs"]), "");
    assert_svn_clean(&fx, "Code/A.cs");
}

#[test]
fn abort_after_the_update_refuses_files_my_commits_touched() {
    // 你在 work 上提交过 A.cs、服务器也改了它：回原分支要的是「你的版本 + 服务器的改动」，
    // 得三方合并，放弃做不了。不回退、记录留着，让用户「继续」
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/A.cs", "a-local\n");
    commit(&fx, "local A");
    write(&fx, "Code/B.cs", "b-wip\n");
    s5(&fx, "op-cap-mine");
    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_update_incomplete", "{}", err.message);
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(err.message.contains("「继续」"), "{}", err.message);
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n", "服务器内容一个字节都没动");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
    assert_eq!(phase(&fx), Some(Phase::CapturingBaseline), "记录原样保留");
    assert!(!svn_lock::is_held(&fx.wc_str()));
}

#[test]
fn abort_after_the_update_refuses_files_my_wip_touched() {
    // 同上，改过 A.cs 的是还没提交的改动
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/A.cs", "a-wip\n");
    s5(&fx, "op-cap-wip");
    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_update_incomplete", "{}", err.message);
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(
        err.message.contains("stash"),
        "有 WIP 时要说它在 stash 里：{}",
        err.message
    );
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(phase(&fx), Some(Phase::CapturingBaseline));
}

#[test]
fn abort_after_the_update_still_returns_when_no_git_file_changed() {
    // 只更新了 git 管不到的文件：回原分支不会覆盖任何服务器内容，照旧回退（A5）
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Art/x.psd", "psd2\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    let j = s5(&fx, "op-cap-art");
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), j.orig_head.unwrap());
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(read(&fx, "Art/x.psd"), "psd2\n");
    assert_eq!(baseline_rev(&fx), 1, "基线没发布");
}

#[test]
fn abort_after_the_update_refuses_to_overwrite_unknown_changes() {
    // A5 的护栏：W-file 在 svn 看来不干净，说明磁盘上不全是服务器内容，不能 -f
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    s5(&fx, "op-cap-g");
    write(&fx, "Code/A.cs", "someone-edited\n");
    assert_eq!(
        abort_sync(&fx.wc_str()).unwrap_err().code,
        "sync_in_unsafe_to_return"
    );
    assert_eq!(
        read(&fx, "Code/A.cs"),
        "someone-edited\n",
        "一个字节都没覆盖"
    );
    assert_eq!(phase(&fx), Some(Phase::CapturingBaseline));
}

// —— publishing-baseline（必测 #73 的 S7 部分）——

#[test]
fn continue_from_publishing_with_the_commit_built_but_not_published() {
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let mut j = s5(&fx, "op-pub1");
    let (tree, c) = built_commit(&fx, &j, None);
    j.phase = Phase::PublishingBaseline;
    j.capture_tree = Some(tree);
    j.new_baseline_oid = Some(c.clone());
    svn_journal::write(&fx.wc_str(), &j).unwrap();

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(
        git(&fx, &["rev-parse", "svn/base"]),
        c,
        "发布的就是记下来的那个 commit，没有重录"
    );
}

#[test]
fn continue_from_publishing_after_the_ref_already_moved() {
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let mut j = s5(&fx, "op-pub2");
    let (tree, c) = built_commit(&fx, &j, None);
    let old = j.baseline_oid_before.clone().unwrap();
    j.phase = Phase::PublishingBaseline;
    j.capture_tree = Some(tree);
    j.new_baseline_oid = Some(c.clone());
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &c, &old]); // 崩在移动 ref 之后

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(git(&fx, &["rev-parse", "svn/base"]), c);
}

#[test]
fn continue_from_publishing_refuses_a_baseline_moved_by_someone_else() {
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let mut j = s5(&fx, "op-pub3");
    let (tree, c) = built_commit(&fx, &j, None);
    let (_, other) = built_commit(&fx, &j, Some(99));
    let old = j.baseline_oid_before.clone().unwrap();
    j.phase = Phase::PublishingBaseline;
    j.capture_tree = Some(tree);
    j.new_baseline_oid = Some(c);
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &other, &old]);

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap_err().code,
        "svn_baseline_moved"
    );
    assert_eq!(
        git(&fx, &["rev-parse", "svn/base"]),
        other,
        "别人的不被覆盖"
    );
    assert_eq!(phase(&fx), Some(Phase::PublishingBaseline));
}

// —— rebase（必测 #69 的 S9 部分）——

#[test]
fn continue_after_resolving_a_rebase_conflict() {
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    write(&fx, "Code/A.cs", "a-resolved\n");
    git(&fx, &["add", "Code/A.cs"]);
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(read(&fx, "Code/A.cs"), "a-resolved\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

// —— 保住 changelist（计划 2026-11-20-svn-changelist-keep T4）——

fn svn_lists(fx: &SvnFixture) -> Vec<(String, String)> {
    let xml = app_lib::engine::svn_cli::run_svn(&fx.wc_str(), &["status", "--xml", "--", "Code@"])
        .unwrap();
    app_lib::engine::svn_xml::parse_changelist_status(&xml)
        .unwrap()
        .into_iter()
        .filter_map(|s| s.changelist.map(|c| (s.path, c)))
        .collect()
}

fn svn_in_wc(fx: &SvnFixture, args: &[&str]) {
    svn_fixtures::svn_cmd(&fx.wc(), args);
}

/// 11-19 的真实形态：文件只在 git 工作区里改、没提交，挂在 IDE 的 changelist 上；更新停在冲突上，
/// 这段时间它在 stash 里、磁盘上是 SVN 原版，IDE 刷新摘掉了 changelist。
#[test]
fn a_changelist_removed_while_an_update_is_stopped_on_a_conflict_comes_back() {
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a-server\n");
    write(&fx, "Code/A.cs", "a-local\n");
    commit(&fx, "local A");
    write(&fx, "Code/B.cs", "b-wip\n");
    svn_in_wc(
        &fx,
        &["changelist", "bundle-build-speed", "--", "Code/B.cs"],
    );
    assert!(matches!(sync(&fx), SyncInOutcome::RebaseConflict { .. }));
    assert_eq!(
        read(&fx, "Code/B.cs"),
        "b1\n",
        "前提：停在冲突上时 B 在 stash 里"
    );
    // 此刻 B 等于 SVN 原版，IDE 刷新时发的就是这条
    svn_in_wc(&fx, &["changelist", "--remove", "--", "Code/B.cs"]);
    assert!(
        app_lib::engine::svn_changelist::settle(&fx.wc_str()).is_none(),
        "停在冲突上时不补挂：B 还是原版，挂上也会被再摘掉"
    );

    write(&fx, "Code/A.cs", "a-resolved\n");
    git(&fx, &["add", "Code/A.cs"]);
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    let s = app_lib::engine::svn_changelist::settle(&fx.wc_str()).expect("流程走完，应当补挂");
    assert_eq!(
        s.report.reattached,
        vec![("Code/B.cs".to_string(), "bundle-build-speed".to_string())]
    );
    assert_eq!(
        svn_lists(&fx),
        vec![("Code/B.cs".to_string(), "bundle-build-speed".to_string())]
    );
    assert!(app_lib::engine::svn_changelist::recheck(&fx.wc_str(), &s.opid).is_some());
    assert!(!app_lib::engine::svn_changelist::record_path(&fx.wc_str()).exists());
}

#[test]
fn a_changelist_removed_during_an_update_that_is_aborted_comes_back() {
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a-server\n");
    write(&fx, "Code/A.cs", "a-local\n");
    commit(&fx, "local A");
    write(&fx, "Code/B.cs", "b-wip\n");
    svn_in_wc(
        &fx,
        &["changelist", "lua-compile-parallel", "--", "Code/B.cs"],
    );
    assert!(matches!(sync(&fx), SyncInOutcome::RebaseConflict { .. }));
    svn_in_wc(&fx, &["changelist", "--remove", "--", "Code/B.cs"]);

    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    app_lib::engine::svn_changelist::settle(&fx.wc_str()).expect("放弃完了，应当补挂");
    assert_eq!(
        svn_lists(&fx),
        vec![("Code/B.cs".to_string(), "lua-compile-parallel".to_string())]
    );
}

#[test]
fn continue_with_unresolved_files_is_refused() {
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_unresolved");
    assert!(err.message.contains("Code/A.cs"));
    assert_eq!(phase(&fx), Some(Phase::Rebase));
}

#[test]
fn abort_a_rebase_conflict_goes_back_to_before() {
    let fx = hybrid_with_colleague();
    let before_head = {
        fx.colleague_commits("Code/A.cs", "a-server\n");
        write(&fx, "Code/A.cs", "a-local\n");
        commit(&fx, "local A");
        write(&fx, "Code/B.cs", "b-wip\n");
        git(&fx, &["rev-parse", "HEAD"])
    };
    assert!(matches!(sync(&fx), SyncInOutcome::RebaseConflict { .. }));
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(read(&fx, "Code/A.cs"), "a-local\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(
        baseline_rev(&fx),
        2,
        "基线保持新的；分支落后于它，是 Phase 1 就有的合法状态"
    );
    assert!(!fx.wc().join(".git/rebase-merge").exists());
}

#[test]
fn abort_after_the_rebase_was_finished_outside_points_to_continue() {
    // 第 75 号 issue（PR 第 49 条第二轮 review 第 5 条）：用户在外面自己解决冲突、走完了 rebase。
    // 这时要回到更新前只能 `reset --hard`，拒绝是对的；但报错要告诉用户点「继续」收尾
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    write(&fx, "Code/A.cs", "a-resolved\n");
    git(&fx, &["add", "Code/A.cs"]);
    run_git_env_editor_true(&fx, &["rebase", "--continue"]);
    let replayed = git(&fx, &["rev-parse", "HEAD"]);

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_rebase_done_outside", "{}", err.message);
    assert_eq!(
        err.message,
        "这次更新的 rebase 已经在外面走完了：分支 `work` 已经重放到新基线上，回不到更新前。\
         记录已保留，请点顶部横幅上的「继续」收尾，它会把未提交的改动放回来。"
    );
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), replayed, "分支没被动");
    assert_eq!(phase(&fx), Some(Phase::Rebase));
    assert_eq!(our_stashes(&fx), 1, "WIP 还在");

    // 照着做
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(read(&fx, "Code/A.cs"), "a-resolved\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
}

#[test]
fn abort_after_an_outside_rebase_onto_a_moved_baseline_does_not_point_to_continue() {
    // 独立 review 第 2 条：外面走完 rebase 之后基线又被挪走，「继续」也走不通
    // （`published_baseline` 拒绝），不能让「放弃」把用户支到「继续」那里去
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    write(&fx, "Code/A.cs", "a-resolved\n");
    git(&fx, &["add", "Code/A.cs"]);
    run_git_env_editor_true(&fx, &["rebase", "--continue"]);
    move_baseline_outside(&fx);

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap_err().code,
        "sync_in_state_changed",
        "前提：「继续」此时也走不通"
    );
    assert_eq!(phase(&fx), Some(Phase::Rebase));
    assert_eq!(our_stashes(&fx), 1, "WIP 还在");
}

/// 在外面跑一条会打开编辑器的 git 命令（`rebase --continue`），接受 git 给的提交信息。
fn run_git_env_editor_true(fx: &SvnFixture, args: &[&str]) {
    app_lib::engine::git_cli::run_git_env(&fx.wc_str(), args, &[("GIT_EDITOR", "true")]).unwrap();
}

#[test]
fn continue_refuses_when_the_branch_moved_during_a_conflict() {
    // Review Focus 4 / A14：冲突期间锁是放开的
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    git(&fx, &["rebase", "--abort"]);
    git(&fx, &["checkout", "-q", "-b", "elsewhere"]);
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap_err().code,
        "sync_in_state_changed"
    );
    assert_eq!(phase(&fx), Some(Phase::Rebase));
    assert_eq!(our_stashes(&fx), 1, "WIP 还在");
}

#[test]
fn continue_replays_again_when_the_rebase_was_aborted_outside() {
    // A14 的另一半：用户在外面 `git rebase --abort`，人还在原分支上、分支没动过。
    // 绝不能直接进 S10——那会把 WIP 放到没有重放过的旧分支上，然后 drop 掉 stash、
    // 宣布完成。原先在这里拒绝；PR #49 review #6 之后改为重新走 S9（与 rebase
    // 没能启动是同一个现场，分不出来，也不需要分）：冲突会原样再出现一次
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    git(&fx, &["rebase", "--abort"]);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert!(matches!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::RebaseConflict { .. }
    ));
    assert_eq!(phase(&fx), Some(Phase::Rebase));
    assert_eq!(our_stashes(&fx), 1, "WIP 还在，没有放到旧分支上");
}

#[test]
fn continue_retries_a_rebase_that_never_started() {
    // PR #49 review #6（实测 git 行为）：rebase 启动就失败时退出 1、不留 rebase 目录、
    // HEAD 不动。挡路的东西清掉之后，「继续」必须能重新走 S9，而不是永远劝用户放弃
    let fx = hybrid_with_colleague();
    s8_left_baseline_bytes(&fx, "op-rb", "b-local\n"); // 没有残留，只是停在 S8 之后
    let lock = fx.wc().join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_rebase_failed", "{}", err.message);
    assert_eq!(phase(&fx), Some(Phase::Rebase));
    std::fs::remove_file(&lock).unwrap();

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(read(&fx, "Code/B.cs"), "b-local\n");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/New.cs"), "wip-new\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn abort_does_not_abort_a_rebase_that_is_not_ours() {
    // PR #49 review #4：冲突期间锁是放开的。用户在外面结束了本次的 rebase、又去
    // rebase 别的分支并停在冲突上——此时点横幅上的「放弃」不能把那次 rebase 中止掉
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    git(&fx, &["rebase", "--abort"]);
    git(&fx, &["checkout", "-q", "-b", "side"]);
    let side = git(&fx, &["rev-parse", "HEAD"]);
    assert!(
        run_git(&fx.wc_str(), &["rebase", "svn/base"]).is_err(),
        "side 也停在冲突上"
    );

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert!(
        fx.wc().join(".git/rebase-merge").exists(),
        "别人的 rebase 原样还在"
    );
    assert_eq!(
        std::fs::read_to_string(fx.wc().join(".git/rebase-merge/head-name"))
            .unwrap()
            .trim(),
        "refs/heads/side"
    );
    assert_eq!(git(&fx, &["rev-parse", "side"]), side);
    assert_eq!(phase(&fx), Some(Phase::Rebase), "记录原样保留");
    assert_eq!(our_stashes(&fx), 1, "WIP 还在");
}

#[test]
fn a_new_rebase_of_the_same_branch_is_not_taken_for_ours() {
    // PR #49 review 第三轮 #2：用户在外面中止本次 rebase，又在**同一条**原分支上 rebase
    // 到别的目标并停在冲突上。head-name 仍是 refs/heads/work，只比分支名会把它认成
    // 本次的，放弃时 `rebase --abort` 丢掉用户在那次 rebase 里的进度
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    git(&fx, &["rebase", "--abort"]);
    git(&fx, &["checkout", "-q", "-b", "other", "svn/base"]);
    write(&fx, "Code/A.cs", "a-other\n");
    commit(&fx, "other A");
    git(&fx, &["checkout", "-q", "work"]);
    let other = git(&fx, &["rev-parse", "other"]);
    assert!(
        run_git(&fx.wc_str(), &["rebase", "other"]).is_err(),
        "work 停在冲突上"
    );

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(
        std::fs::read_to_string(fx.wc().join(".git/rebase-merge/onto"))
            .unwrap()
            .trim(),
        other,
        "用户的 rebase 原样还在"
    );
    assert_eq!(phase(&fx), Some(Phase::Rebase));
    assert_eq!(our_stashes(&fx), 1);
}

/// 外部把 `svn/base` 挪到一个新 commit 上（同一棵树），返回新 OID。
fn move_baseline_outside(fx: &SvnFixture) -> String {
    let moved = git(
        fx,
        &[
            "commit-tree",
            "svn/base^{tree}",
            "-p",
            "svn/base",
            "-m",
            "moved",
        ],
    );
    git(fx, &["update-ref", "refs/heads/svn/base", &moved]);
    moved
}

#[test]
fn abort_does_not_abort_a_new_rebase_onto_a_moved_baseline() {
    // PR #49 review 第四轮 P1-1（实测）：本次 rebase 被外部中止、基线随后被挪走、用户在同一
    // 原分支上 rebase 到新基线。head-name / orig-head / onto（对**当前** svn/base）全对得上，
    // 原先会把用户的 rebase 当成本次的中止掉。onto 要比 journal 里本次发布的那一个
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    git(&fx, &["rebase", "--abort"]);
    let moved = move_baseline_outside(&fx);
    assert!(
        run_git(&fx.wc_str(), &["rebase", "svn/base"]).is_err(),
        "停在冲突上"
    );

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(
        std::fs::read_to_string(fx.wc().join(".git/rebase-merge/onto"))
            .unwrap()
            .trim(),
        moved,
        "用户的 rebase 原样还在"
    );
    assert_eq!(phase(&fx), Some(Phase::Rebase));
}

#[test]
fn a_baseline_moved_before_the_replay_is_refused() {
    // 同一根因：S9 的目标不能是「此刻的 svn/base」，得是本次发布的那一个
    let fx = hybrid_with_colleague();
    let j = s8_left_baseline_bytes(&fx, "op-drift", "b-local\n");
    let work = git(&fx, &["rev-parse", "work"]);
    move_baseline_outside(&fx);

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(git(&fx, &["rev-parse", "work"]), work, "没有重放");
    assert_eq!(j.orig_head.unwrap(), work);
    assert_eq!(phase(&fx), Some(Phase::BaselineReady));
}

#[test]
fn a_baseline_moved_while_still_on_it_is_refused_before_switching_back() {
    // PR #49 Codex review #4：崩在 baseline-ready、HEAD 还在基线分支上，随后基线被外部挪走。
    // 核对本次发布的基线原先排在 S8 切分支、清残留之后——拒绝之前工作区已经变了
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let mut j = s5(&fx, "op-drift-s8");
    let (tree, c) = built_commit(&fx, &j, None);
    let old = j.baseline_oid_before.clone().unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &c, &old]);
    git(&fx, &["read-tree", "svn/base"]); // 与 S7 的 align_index 同一结果
    j.phase = Phase::BaselineReady;
    j.capture_tree = Some(tree);
    j.new_baseline_oid = Some(c);
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    move_baseline_outside(&fx);
    let b = read(&fx, "Code/B.cs");

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(
        git(&fx, &["symbolic-ref", "--short", "HEAD"]),
        "svn/base",
        "没有切走"
    );
    assert_eq!(read(&fx, "Code/B.cs"), b, "磁盘没动");
    assert_eq!(phase(&fx), Some(Phase::BaselineReady));
}

#[test]
fn continue_restoring_refuses_a_baseline_moved_back() {
    // 同一根因的第三处：往前走时的放回复核。把基线挪回更新前的位置——它仍是 HEAD 的
    // 祖先，只比「当前 svn/base 是不是祖先」会放行
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/N.cs", "server\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    write(&fx, "Code/N.cs", "mine\n");
    let before = git(&fx, &["rev-parse", "svn/base"]);
    assert!(matches!(sync(&fx), SyncInOutcome::StashBlocked { .. }));
    std::fs::rename(fx.wc().join("Code/N.cs"), fx.wc().join("Code/N.server.cs")).unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &before]);

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(our_stashes(&fx), 1);
    assert_eq!(phase(&fx), Some(Phase::ApplyingStash));
}

#[test]
fn rebuilding_the_baseline_is_refused_while_a_sync_is_unfinished() {
    // 纵深防御：冲突期间锁是放开的，`assert_not_syncing` 只看锁。界面在未收尾时藏起了
    // 重建 / 迁移入口，但后端不能靠界面挡——它们会移动本次同步依赖的基线
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    let base = git(&fx, &["rev-parse", "svn/base"]);
    let err = app_lib::commands::svn::svn_rebuild_baseline(fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_unfinished", "{}", err.message);
    let err = app_lib::commands::svn::svn_migrate_eol(fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_unfinished", "{}", err.message);
    assert_eq!(git(&fx, &["rev-parse", "svn/base"]), base);
}

// —— applying-stash ——

/// 同事改了 A.cs，你手上有一份未提交的 A.cs：S10 放回时冲突。返回 stash OID。
fn a_stash_conflict(fx: &SvnFixture) -> String {
    fx.colleague_commits("Code/A.cs", "a-server\n");
    write(fx, "Code/A.cs", "a-wip\n");
    match sync(fx) {
        SyncInOutcome::StashConflict { stash_oid, .. } => stash_oid,
        o => panic!("应当是 stash 冲突：{o:?}"),
    }
}

#[test]
fn continue_after_resolving_a_stash_conflict_keeps_the_backup() {
    // PR #49 review 第四轮 P1-2（方案 A）：冲突之后磁盘上的 WIP 是用户手工处理过的，
    // 我们证明不了它还完整——stash 里那份可能是唯一的备份，一律留给用户，不 drop
    let fx = hybrid_with_colleague();
    let oid = a_stash_conflict(&fx);
    write(&fx, "Code/A.cs", "a-merged\n");
    git(&fx, &["add", "Code/A.cs"]);
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Settled {
            stash_oid: oid,
            rolled_back: false
        }
    );
    assert_eq!(our_stashes(&fx), 1, "备份留在 stash 列表里");
    assert_eq!(
        git(&fx, &["for-each-ref", "refs/mygitclient/"]),
        "",
        "钉住的 ref 已删"
    );
    assert_eq!(read(&fx, "Code/A.cs"), "a-merged\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn continue_after_the_wip_was_reset_away_does_not_delete_the_only_backup() {
    // PR #49 review 第四轮 P1-2（实测）：冲突之后外部 `reset --hard svn/base`，冲突与磁盘上
    // 的 WIP 都没了，而 HEAD 仍以基线为祖先、没有未解决的文件——原先会 drop 掉唯一的备份、报 Done
    let fx = hybrid_with_colleague();
    let oid = a_stash_conflict(&fx);
    git(&fx, &["reset", "-q", "--hard", "svn/base"]);

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Settled {
            stash_oid: oid.clone(),
            rolled_back: false
        }
    );
    assert_eq!(our_stashes(&fx), 1, "唯一的备份还在");
    let p = git(&fx, &["show", &format!("{oid}:Code/A.cs")]);
    assert_eq!(p, "a-wip", "从备份里取得回 WIP");
}

#[test]
fn continue_after_a_crash_between_drop_and_clearing_the_record_claims_no_backup() {
    // PR #49 Codex review #1：干净放回后先落 `stashApplied=true`、再 drop、最后删 journal。
    // 崩在 drop 之后、删 journal 之前，重开点「继续」原先走 Kept，报「备份还在 stash 里」——
    // 而它已经删了。现场用「冲突解决后按我们自己的方式 drop」构造：journal、stash 栈、
    // 钉住的 ref 与那一刻相同
    let fx = hybrid_with_colleague();
    let oid = a_stash_conflict(&fx);
    write(&fx, "Code/A.cs", "a-merged\n");
    git(&fx, &["add", "Code/A.cs"]);
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    drop_wip(&fx.wc_str(), &j.opid, &oid).unwrap();

    assert!(matches!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { .. }
    ));
    assert_eq!(our_stashes(&fx), 0);
    assert_eq!(phase(&fx), None);
}

/// `oid` 在 stash 栈里的位置（`stash@{n}` 的 n）。
fn stash_index(fx: &SvnFixture, oid: &str) -> usize {
    git(fx, &["log", "-g", "--format=%H", "refs/stash"])
        .lines()
        .position(|l| l.trim() == oid)
        .expect("在 stash 栈里")
}

#[test]
fn the_app_does_not_drop_the_sync_backup_while_the_sync_is_unfinished() {
    // PR #49 Codex review #2：冲突出口放开了锁，应用内的删除 / pop stash 只看锁。
    // 删掉本次那条之后再「继续」，Kept 会拆掉最后一个钉子——原始备份就再也找不回了
    let fx = hybrid_with_colleague();
    write(&fx, "Code/B.cs", "b-other\n");
    git(
        &fx,
        &["stash", "push", "-q", "-m", "other", "--", "Code/B.cs"],
    );
    let other = git(&fx, &["rev-parse", "refs/stash"]);
    let oid = a_stash_conflict(&fx);
    let root = fx.wc_str();

    let i = stash_index(&fx, &oid);
    let err = app_lib::commands::stash::stash_drop(root.clone(), i, oid.clone()).unwrap_err();
    assert_eq!(err.code, "sync_in_unfinished", "{}", err.message);
    let err = app_lib::commands::stash::stash_pop(root.clone(), i).unwrap_err();
    assert_eq!(err.code, "sync_in_unfinished", "{}", err.message);
    assert_eq!(our_stashes(&fx), 1, "本次的备份还在");

    // 别的 stash 照常能删
    app_lib::commands::stash::stash_drop(root, stash_index(&fx, &other), other.clone()).unwrap();
    assert_eq!(git(&fx, &["stash", "list"]).lines().count(), 1);
}

#[test]
fn continue_after_moving_a_colliding_file_applies_the_stash() {
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/N.cs", "server\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    write(&fx, "Code/N.cs", "mine\n");
    assert!(matches!(sync(&fx), SyncInOutcome::StashBlocked { .. }));
    std::fs::rename(fx.wc().join("Code/N.cs"), fx.wc().join("Code/N.server.cs")).unwrap();
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(read(&fx, "Code/N.cs"), "mine\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn continue_does_not_put_the_wip_on_a_branch_switched_to_meanwhile() {
    // PR #49 review 第三轮 #1：撞名挡住时一个字节都没放回、锁已放开，工作区是干净的，
    // 用户可以随手切走。此时「继续」不能把原分支的 WIP 放到别的分支上再删掉备份
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/N.cs", "server\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    write(&fx, "Code/N.cs", "mine\n");
    assert!(matches!(sync(&fx), SyncInOutcome::StashBlocked { .. }));
    std::fs::rename(fx.wc().join("Code/N.cs"), fx.wc().join("Code/N.server.cs")).unwrap();
    git(&fx, &["checkout", "-q", "-b", "elsewhere"]);

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(
        read(&fx, "Code/B.cs"),
        "b1\n",
        "一个字节都没放到 elsewhere 上"
    );
    assert_eq!(our_stashes(&fx), 1, "备份还在");
    assert_eq!(phase(&fx), Some(Phase::ApplyingStash), "记录原样保留");
}

#[test]
fn continue_after_a_blocked_rollback_refuses_a_moved_branch() {
    // 同上，往回走的方向：分支必须仍在更新前的位置
    let fx = hybrid_with_colleague();
    a_rollback_blocked_by_a_server_added_file(&fx);
    std::fs::rename(fx.wc().join("Code/N.cs"), fx.wc().join("Code/N.server.cs")).unwrap();
    write(&fx, "Code/A.cs", "moved\n");
    commit(&fx, "moved meanwhile");

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed", "{}", err.message);
    assert_eq!(our_stashes(&fx), 1, "备份还在");
    assert_eq!(phase(&fx), Some(Phase::ApplyingStash));
}

#[test]
fn abort_while_applying_the_stash_keeps_the_stash_for_the_user() {
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/N.cs", "server\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    write(&fx, "Code/N.cs", "mine\n");
    let oid = match sync(&fx) {
        SyncInOutcome::StashBlocked { stash_oid, .. } => stash_oid,
        o => panic!("应当被撞名挡住：{o:?}"),
    };
    // 2c 独立 review I1：这里一个字节都没放回，结局不能是 `Aborted`——
    // 界面对 `Aborted` 说的是「已回到更新前的分支，未提交的改动已放回」，两句都是假的
    assert_eq!(
        abort_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Released {
            stash_oid: oid,
            rolled_back: false
        }
    );
    assert_eq!(read(&fx, "Code/B.cs"), "b1\n", "确实没放回");
    assert_eq!(our_stashes(&fx), 1, "备份留在 stash 列表里给用户");
    assert_eq!(
        git(&fx, &["for-each-ref", "refs/mygitclient/"]),
        "",
        "钉住的 ref 已删"
    );
    assert_eq!(phase(&fx), None);
}

/// S5 冲突 → 回退；服务器这次新增的 `Code/N.cs`（svn 的文件，不在旧基线里，
/// `checkout -f` 不碰它）挡住了放回你那份同名未跟踪文件。回退停在 `applying-stash`。
///
/// 冲突用工作副本根（白名单的上级目录）上的属性冲突：git 不管的文件上的内容冲突从设计 2026-11-28 起
/// 不再回退，白名单外目录上的冲突从 2026-12-05 起也不再回退。
fn a_rollback_blocked_by_a_server_added_file(fx: &SvnFixture) -> String {
    property_conflict_on(fx, ".");
    fx.colleague_commits("Code/N.cs", "server\n");
    write(fx, "Code/B.cs", "b-wip\n");
    write(fx, "Code/N.cs", "mine\n");
    let head = git(fx, &["rev-parse", "HEAD"]);
    let err = run_sync_in(&fx.wc_str(), &expect(fx)).unwrap_err();
    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    assert!(
        err.message.contains("放回未提交的改动时遇到问题"),
        "{}",
        err.message
    );
    assert_eq!(git(fx, &["rev-parse", "HEAD"]), head, "分支回到了更新前");
    assert_eq!(baseline_rev(fx), 1, "基线没有推进");
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    assert_eq!(j.phase, Phase::ApplyingStash);
    j.stash_oid.unwrap()
}

#[test]
fn continue_after_a_blocked_rollback_is_not_reported_as_an_update() {
    // PR #49 review #3：`applying-stash` 两个方向共用。往回走时继续不能报 `Done`
    // ——前端对 Done 不弹任何提示，用户会以为已经更新好了
    let fx = hybrid_with_colleague();
    a_rollback_blocked_by_a_server_added_file(&fx);
    std::fs::rename(fx.wc().join("Code/N.cs"), fx.wc().join("Code/N.server.cs")).unwrap();

    assert_eq!(continue_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(read(&fx, "Code/N.cs"), "mine\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(our_stashes(&fx), 0);
    assert_eq!(phase(&fx), None);
}

#[test]
fn abort_after_a_blocked_rollback_says_the_branch_went_back() {
    // PR #49 review #3 的另一半：`released` 原先一律说「分支已经在新基线上」
    let fx = hybrid_with_colleague();
    let oid = a_rollback_blocked_by_a_server_added_file(&fx);
    assert_eq!(
        abort_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Released {
            stash_oid: oid,
            rolled_back: true
        }
    );
    assert_eq!(read(&fx, "Code/N.cs"), "server\n", "一个字节都没放回");
    assert_eq!(our_stashes(&fx), 1, "备份留在 stash 列表里给用户");
    assert_eq!(phase(&fx), None);
}

// —— 边界 ——

#[test]
fn a_sync_out_journal_is_not_touched() {
    // A13
    let fx = hybrid_with_colleague();
    let j = Journal {
        opid: "out".into(),
        flow: Flow::SyncOut,
        phase: Phase::Prepare,
        started_at: 1,
        ..Default::default()
    };
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap_err().code,
        "sync_out_not_supported"
    );
    assert_eq!(
        abort_sync(&fx.wc_str()).unwrap_err().code,
        "sync_out_not_supported"
    );
    assert_eq!(phase(&fx), Some(Phase::Prepare));
}

#[test]
fn continue_without_a_record_says_so() {
    let fx = hybrid_with_colleague();
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap_err().code,
        "sync_no_unfinished"
    );
}

// —— S3 / S4 / S5 失败回退（spec §13 前五行）——

#[test]
fn a_lying_baseline_is_caught_at_s4_and_rolled_back() {
    // S4 是双保险（§7.4）：revision 对得上，内容却对不上
    let fx = hybrid_with_colleague();
    let root = fx.wc_str();
    let old = git(&fx, &["rev-parse", "svn/base"]);
    let idx = TempIndex::from_head(&root).unwrap();
    idx.replace_blob(&root, "Code/A.cs", b"lie\n").unwrap();
    let tree = idx.write_tree(&root).unwrap();
    let t = parse_trailer(&git(&fx, &["log", "-1", "--format=%B", "svn/base"])).unwrap();
    let lie = create_baseline_commit(&root, &tree, Some(&old), &(&t).into()).unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &lie, &old]);
    write(&fx, "Code/B.cs", "b-wip\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);

    let err = run_sync_in(&root, &expect(&fx)).unwrap_err();
    assert_eq!(err.code, "sync_in_baseline_stale");
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(err.message.contains("已回到分支 `work`"), "{}", err.message);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(&fx, "Code/A.cs"), "a1\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
    assert_eq!(
        git(&fx, &["rev-parse", "svn/base"]),
        lie,
        "失败只回滚自己（§12.4），不去修基线"
    );
}

#[test]
fn a_server_unreachable_when_s5_starts_returns_to_the_original_branch() {
    // Review Focus 3 的回退出口：从「S3 之后崩溃」继续，S5 一开始就连不上服务器（fixture 仓库被
    // 改名），一个文件都没换。WIP 回来、HEAD 回原分支、基线不动、锁释放。
    //
    // 原名 `update_failure_returns_to_the_original_branch`，说的是「S5 途中断网」，测的却不是
    // （第 75 号 issue，M6）。update 换掉了一部分文件之后才失败的现场见
    // `a_half_done_update_that_fails_keeps_the_record_instead_of_writing_old_content_back`：
    // 按 2026-11-28 的 A5 修订那种现场**不回退**，与这里的结局不同
    let fx = hybrid_with_colleague();
    with_wip(&fx);
    let j = s1(&fx, "op-net");
    git(&fx, &["checkout", "-q", "svn/base"]);
    let repo = fx.repo();
    let gone = fx.path().join("repo-gone");
    std::fs::rename(&repo, &gone).unwrap();
    let r = continue_sync(&fx.wc_str());
    std::fs::rename(&gone, &repo).unwrap();

    let err = r.unwrap_err();
    assert_eq!(err.code, "sync_in_update_failed");
    // 仓库不见了（file:// 上是 E180001）就是「连不上」；回退了，所以下一步是再点「更新」
    assert!(err.message.contains("连不上 SVN 服务器"), "{}", err.message);
    assert!(err.message.contains("再点「更新」"), "{}", err.message);
    assert!(err.message.contains("已回到分支"), "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), j.orig_head.unwrap());
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 1);
    assert_eq!(phase(&fx), None);
    assert!(!svn_lock::is_held(&fx.wc_str()));
}

/// 造「svn update 跑到一半就失败」的现场（2026-11-27：E200033 锁超时）：同事改了 A.cs（r2），
/// 你在 work 上提交过 B.cs、手上有未提交的 B.cs 改动。S1–S3 做完之后，`svn update Code/A.cs`
/// 只把这一个 git 管的文件更新到 r2（磁盘与 SVN 记的 revision 一起前进，SVN 看来是干净的），
/// 其余停在 r1，phase 停在 stashed——与半截的 update 留下的工作副本形状相同，只是没有写锁。
/// 真的跑到 S5 时 S3 一定先落盘了 `leftOrig`，这里照做。
fn half_updated(fx: &SvnFixture, opid: &str) {
    with_wip(fx);
    s3_then_partial_update(fx, opid, "Code/A.cs");
    assert_eq!(read(fx, "Code/A.cs"), "a2\n");
}

/// S1 之后按 `from_stashed` 的顺序走 S3（先落盘 `leftOrig` 再切基线），再只 update `path`。
fn s3_then_partial_update(fx: &SvnFixture, opid: &str, path: &str) {
    let mut j = s1(fx, opid);
    j.left_orig = true;
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    git(fx, &["checkout", "-q", "svn/base"]);
    svn_fixtures::svn_cmd(&fx.wc(), &["update", path, "--non-interactive"]);
}

#[test]
fn a_half_done_update_that_fails_keeps_the_record_instead_of_writing_old_content_back() {
    // 2026-11-27 现场第 ③ 条：update 失败后回原分支，`checkout -f` 把已更新到 r2 的 A.cs
    // 写回 a1，SVN 却记着 r2，同事的改动变成了「你的本地修改」。服务器不可达造出 S5 的失败
    let fx = hybrid_with_colleague();
    half_updated(&fx, "op-half");
    let repo = fx.repo();
    let gone = fx.path().join("repo-gone");
    std::fs::rename(&repo, &gone).unwrap();
    let r = continue_sync(&fx.wc_str());
    std::fs::rename(&gone, &repo).unwrap();

    let err = r.unwrap_err();
    assert_eq!(err.code, "sync_in_update_incomplete", "{}", err.message);
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(err.message.contains("「继续」"), "{}", err.message);
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n", "服务器内容没被写回旧版");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
    assert_eq!(phase(&fx), Some(Phase::Stashed), "记录留给「继续」");
    assert_eq!(our_stashes(&fx), 1, "WIP 还在 stash 里");
    assert_eq!(baseline_rev(&fx), 1);
    assert!(!svn_lock::is_held(&fx.wc_str()));

    // 服务器回来之后「继续」把更新跑完
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(phase(&fx), None);
}

/// 按 Zed 的方式（读写删都共享）开着一个文件：svn 用 rename 覆盖替换它会被拒绝（2026-11-30 实测）。
#[cfg(windows)]
fn hold_like_an_editor(fx: &SvnFixture, rel: &str) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2 | 0x4)
        .open(fx.wc().join(rel))
        .unwrap()
}

#[cfg(windows)]
#[test]
fn a_held_file_the_update_would_replace_is_refused_before_anything_moves() {
    // 2026-11-30 事故的事前拦截：预览就点名文件和进程，执行时锁内复核同样拦下，什么都不动
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/B.cs", "b2\n");
    write(&fx, "Code/A.cs", "a-wip\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let held = hold_like_an_editor(&fx, "Code/B.cs");

    let err = preview_sync_in(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_files_in_use", "{}", err.message);
    assert!(err.message.contains("Code/B.cs"), "{}", err.message);
    assert!(
        err.message.contains(&format!("PID {}", std::process::id())),
        "要点名占着它的进程：{}",
        err.message
    );
    let e = SyncInExpect {
        orig_branch: "work".into(),
        orig_head: head.clone(),
        baseline_oid: git(&fx, &["rev-parse", "svn/base"]),
    };
    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    drop(held);
    assert_eq!(err.code, "sync_in_files_in_use", "{}", err.message);
    assert_eq!(phase(&fx), None, "没有记录");
    assert_eq!(our_stashes(&fx), 0, "没有 stash");
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(&fx, "Code/A.cs"), "a-wip\n");

    // 关掉之后照常更新
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
}

/// 预览之后、update 进行中才被打开的文件拦不住，由失败路径兜底：造这个现场要跳过事前拦截。
#[cfg(windows)]
fn sync_in_while_held(fx: &SvnFixture, rel: &str) -> app_lib::error::GitError {
    let e = expect(fx);
    let held = hold_like_an_editor(fx, rel);
    app_lib::engine::svn_sync_check::skip_in_use_probe_on_this_thread(true);
    let r = run_sync_in(&fx.wc_str(), &e);
    app_lib::engine::svn_sync_check::skip_in_use_probe_on_this_thread(false);
    drop(held);
    r.unwrap_err()
}

#[cfg(windows)]
#[test]
fn an_update_cut_off_by_a_held_file_keeps_the_record_and_continues_after_cleanup() {
    // 2026-11-30 事故的形状：B.cs 被编辑器开着，svn 换不掉它，同目录的 A.cs 也停在旧内容（wc.db 已记新版，
    // 两个都显示 `M`）。原来这里被当成「不知道是谁改的」拦下，提示叫人点「放弃」，而「放弃」走同一道判定。
    // 现在：自动 Clean up 也被挡住时点名文件和进程、记录留着；松开之后「继续」自己 Clean up 再跑完
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    fx.colleague_commits("Code/B.cs", "b2\n");
    write(&fx, "Code/New.cs", "wip\n");

    let err = sync_in_while_held(&fx, "Code/B.cs");
    assert_eq!(err.code, "sync_in_files_in_use", "{}", err.message);
    assert!(err.message.contains("Code/B.cs"), "{}", err.message);
    assert!(
        err.message.contains(&format!("PID {}", std::process::id())),
        "{}",
        err.message
    );
    assert!(err.message.contains("你的改动没丢"), "{}", err.message);
    assert!(err.message.contains("「继续」"), "{}", err.message);
    // 事故报告第 ⑥ 条：文件被占跟网络无关，不提 VPN；也不再叫人自己去 Clean up
    assert!(!err.message.contains("VPN"), "{}", err.message);
    assert!(!err.message.contains("不知道是谁改的"), "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
    assert_eq!(phase(&fx), Some(Phase::Stashed));
    assert_eq!(our_stashes(&fx), 1);

    // 恢复框要的东西：失败原因写进记录，「改动在哪」读得出来
    app_lib::engine::svn_sync_in::remember_failure(&fx.wc_str(), &err, None);
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    assert_eq!(j.last_error.as_ref().unwrap().code, "sync_in_files_in_use");
    let w = app_lib::engine::svn_sync_in::wip_where(&fx.wc_str(), &j);
    assert!(w.on_baseline);
    let base = j.baseline_oid_before.clone().unwrap();
    let head = j.orig_head.clone().unwrap();
    let expected: u32 = git(&fx, &["rev-list", "--count", &format!("{base}..{head}")])
        .parse()
        .unwrap();
    assert_eq!(w.commits, Some(expected));
    assert_eq!(w.stash_files, Some(1), "未跟踪的 Code/New.cs");
    // 「记录已经在了」不是这条记录的失败原因，不覆盖；入口开始时是另一条记录的，也不覆盖
    app_lib::engine::svn_sync_in::remember_failure(
        &fx.wc_str(),
        &app_lib::error::GitError::new("sync_in_unfinished", "x"),
        None,
    );
    app_lib::engine::svn_sync_in::remember_failure(
        &fx.wc_str(),
        &app_lib::error::GitError::new("sync_in_state_changed", "y"),
        Some("another-opid"),
    );
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    assert_eq!(j.last_error.unwrap().code, "sync_in_files_in_use");

    // 松开之后直接点「继续」：不用先去 TortoiseSVN 里 Clean up
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 3 }
    );
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b2\n");
    assert_eq!(read(&fx, "Code/New.cs"), "wip\n");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_svn_clean(&fx, "Code/B.cs");
}

#[cfg(windows)]
#[test]
fn an_update_cut_off_inside_an_external_continues_after_release() {
    // 独立 review H1：用户项目的白名单在 external 里，external 有自己的 wc.db 和工作队列。被占的文件在
    // external 里时锁留在 external 根上，只查 / 只清主工作副本根的话「继续」照样被当成「不知道是谁改的」
    let fx = svn_fixtures::hybrid_whitelist_in_external();
    fx.colleague_commits("A.cs", "a-server\n");
    write(&fx, "code/New.cs", "wip\n");

    let err = sync_in_while_held(&fx, "code/A.cs");
    assert_eq!(err.code, "sync_in_files_in_use", "{}", err.message);
    assert!(err.message.contains("code/A.cs"), "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 3 }
    );
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "code/A.cs"), "a-server\n");
    assert_eq!(read(&fx, "code/New.cs"), "wip\n");
}

#[cfg(windows)]
#[test]
fn abort_after_an_update_cut_off_by_a_held_file_goes_back_once_released() {
    // 同一现场点「放弃」：2026-11-30 时它被 svn 自己的残留拦下（Clean up 之前 A.cs、B.cs 都显示 `M`）。
    // 现在先自动 Clean up，A.cs / B.cs 装上服务器内容；你的提交和 WIP 都没碰过它们，回原分支后保留服务器内容
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    fx.colleague_commits("Code/B.cs", "b2\n");
    write(&fx, "Code/New.cs", "wip\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let err = sync_in_while_held(&fx, "Code/B.cs");
    assert_eq!(err.code, "sync_in_files_in_use", "{}", err.message);

    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(&fx, "Code/New.cs"), "wip\n");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b2\n");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_svn_clean(&fx, "Code/B.cs");
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
    // 根目录还留着 incomplete（Clean up 不清它），而基线落后：下一次预览按现有规矩拦下，
    // 并说清对哪个目录做什么（计划未决 2，决策日志）
    let err = preview_sync_in(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_wc_incomplete", "{}", err.message);
}

#[test]
fn abort_after_a_half_done_update_goes_back_without_writing_old_content() {
    // 同一现场点「放弃」：update 一直跑不完时这是唯一的出口（独立 review 第 1 条），
    // 而 A.cs 你的提交和 WIP 都没碰过，回原分支后保留服务器内容
    let fx = hybrid_with_colleague();
    half_updated(&fx, "op-half-abort");
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn abort_after_a_half_done_update_that_deleted_a_file_does_not_bring_it_back() {
    // 服务器删掉的 git 管的文件：`checkout -f` 会把它写回来，SVN 却记着已删除
    let fx = hybrid_with_colleague();
    let wc2 = fx.wc2();
    svn_fixtures::svn_cmd(&wc2, &["update", "--non-interactive"]);
    svn_fixtures::svn_cmd(&wc2, &["delete", "Code/A.cs", "--non-interactive"]);
    svn_fixtures::svn_cmd(&wc2, &["commit", "-m", "del A", "--non-interactive"]);
    write(&fx, "Code/B.cs", "b-wip\n");
    s3_then_partial_update(&fx, "op-half-del", "Code/A.cs");
    assert!(!fx.wc().join("Code/A.cs").exists());

    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert!(!fx.wc().join("Code/A.cs").exists(), "没被写回来");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);

    // 下次更新：基线跟上，A.cs 的删除与新基线一致
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert!(!fx.wc().join("Code/A.cs").exists());
    assert_eq!(git(&fx, &["status", "--porcelain", "--", "Code/A.cs"]), "");
}

#[cfg(windows)]
#[test]
fn an_abort_stopped_by_a_held_file_finishes_on_the_next_abort() {
    // 第三轮 review 第 1 条：A.cs 被别的程序以 share=Read 占着，`checkout -f` 写不进去、
    // 写回服务器内容也写不进去。记录里留着存下的服务器内容：此时「继续」被拒，
    // 关掉占用的程序后再点「放弃」接着写完，不把那份服务器内容当成来源不明的改动
    use std::os::windows::fs::OpenOptionsExt;
    let fx = hybrid_with_colleague();
    half_updated(&fx, "op-held-abort");

    const FILE_SHARE_READ: u32 = 0x1;
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(fx.wc().join("Code/A.cs"))
        .unwrap();
    let first = abort_sync(&fx.wc_str());
    let refused = continue_sync(&fx.wc_str());
    drop(held);

    let err = first.unwrap_err();
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    assert_eq!(j.kept_server.len(), 1, "服务器内容的清单已落盘");
    assert_eq!(
        refused.unwrap_err().code,
        "sync_in_abort_unfinished",
        "放弃动了手，只能接着放弃"
    );

    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn abort_after_a_half_done_update_allows_a_file_my_branch_changed_to_the_same_content() {
    // 第三轮 review：分支把 A.cs 改成了与服务器一模一样的内容，回原分支写下的就是服务器内容，
    // 没有要合并的，不能因此卡住放弃
    let fx = hybrid_with_colleague();
    write(&fx, "Code/A.cs", "a2\n");
    commit(&fx, "same as server");
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    s3_then_partial_update(&fx, "op-same", "Code/A.cs");
    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(git(&fx, &["status", "--porcelain", "--", "Code/A.cs"]), "");
}

#[test]
fn abort_after_a_half_done_update_refuses_an_ignored_server_file_my_branch_force_added() {
    // 第三轮 review：原分支 `add -f` 跟踪着被忽略的路径，`-f` 同样会盖掉服务器新增的同名文件
    let fx = hybrid_with_colleague();
    let exclude = fx.wc().join(".git/info/exclude");
    let mut ex = std::fs::read_to_string(&exclude).unwrap_or_default();
    ex.push_str("\nN.cs\n");
    std::fs::write(&exclude, ex).unwrap();
    write(&fx, "Code/N.cs", "mine\n");
    git(&fx, &["add", "-f", "Code/N.cs"]);
    commit(&fx, "local N");
    fx.colleague_commits("Code/N.cs", "server\n");
    s3_then_partial_update(&fx, "op-ignored", "Code/N.cs");
    assert_eq!(read(&fx, "Code/N.cs"), "server\n");

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_update_incomplete", "{}", err.message);
    assert_eq!(read(&fx, "Code/N.cs"), "server\n", "没被分支的版本盖掉");
}

#[test]
fn abort_after_a_half_done_update_refuses_a_server_file_my_branch_also_added() {
    // 终审 review 第 1 条：你在 work 上（只在 git 里）提交了 Code/N.cs，同事在 SVN 上新增了同名
    // 文件。它在 svn/base 上是未跟踪文件，`checkout -f work` 会用分支的版本盖掉服务器的
    let fx = hybrid_with_colleague();
    write(&fx, "Code/N.cs", "mine\n");
    git(&fx, &["add", "Code/N.cs"]);
    commit(&fx, "local N");
    fx.colleague_commits("Code/N.cs", "server\n");
    s3_then_partial_update(&fx, "op-half-add", "Code/N.cs");
    assert_eq!(read(&fx, "Code/N.cs"), "server\n");

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_update_incomplete", "{}", err.message);
    assert!(err.message.contains("Code/N.cs"), "{}", err.message);
    assert_eq!(read(&fx, "Code/N.cs"), "server\n", "没被分支的版本盖掉");
    assert_svn_clean(&fx, "Code/N.cs");
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
    assert_eq!(phase(&fx), Some(Phase::Stashed));

    // 自动出口同理：S5 失败时也不回退
    let repo = fx.repo();
    let gone = fx.path().join("repo-gone");
    std::fs::rename(&repo, &gone).unwrap();
    let r = continue_sync(&fx.wc_str());
    std::fs::rename(&gone, &repo).unwrap();
    let err = r.unwrap_err();
    assert_eq!(err.code, "sync_in_update_incomplete", "{}", err.message);
    assert_eq!(read(&fx, "Code/N.cs"), "server\n");
    assert_eq!(phase(&fx), Some(Phase::Stashed));
}

#[test]
fn abort_after_a_half_done_update_that_deleted_a_file_my_commit_changed_is_refused() {
    // 你提交过 A.cs、服务器把它删了：回原分支该留哪一边要人来定，只能「继续」
    let fx = hybrid_with_colleague();
    write(&fx, "Code/A.cs", "a-local\n");
    commit(&fx, "local A");
    let wc2 = fx.wc2();
    svn_fixtures::svn_cmd(&wc2, &["update", "--non-interactive"]);
    svn_fixtures::svn_cmd(&wc2, &["delete", "Code/A.cs", "--non-interactive"]);
    svn_fixtures::svn_cmd(&wc2, &["commit", "-m", "del A", "--non-interactive"]);
    s3_then_partial_update(&fx, "op-half-del-mine", "Code/A.cs");
    assert!(!fx.wc().join("Code/A.cs").exists());

    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_update_incomplete", "{}", err.message);
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(
        !err.message.contains("stash"),
        "没有 WIP 时不能让用户去 stash 里找：{}",
        err.message
    );
    assert!(!fx.wc().join("Code/A.cs").exists(), "没被写回来");
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
    assert_eq!(phase(&fx), Some(Phase::Stashed));
}

/// 一行 `svn status` 的前 7 列（状态列），路径不要。
fn svn_status_cols(fx: &SvnFixture, rel: &str) -> String {
    let st = app_lib::engine::svn_cli::run_svn(&fx.wc_str(), &["status", "--", rel]).unwrap();
    st.lines()
        .find(|l| l.ends_with(&rel.replace('/', "\\")) || l.ends_with(rel))
        .map(|l| l[..7].to_string())
        .unwrap_or_default()
}

/// 更新完成、基线推进、WIP 放回、journal 删掉：git 这一侧与没有冲突时完全一样。
fn assert_update_finished(fx: &SvnFixture, out: SyncInOutcome, rev: u64) {
    assert_eq!(out, SyncInOutcome::Done { new_rev: rev });
    assert_eq!(baseline_rev(fx), rev, "基线推进");
    assert_eq!(git(fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(fx, "Code/A.cs"), "a2\n", "服务器的代码改动到了");
    assert_eq!(read(fx, "Code/B.cs"), "b-wip\n", "WIP 回来了");
    assert_eq!(phase(fx), None);
    assert_eq!(our_stashes(fx), 0);
    assert!(!svn_lock::is_held(&fx.wc_str()));
}

#[test]
fn a_content_conflict_outside_git_no_longer_rolls_back() {
    // 设计 2026-11-28 §2.1：用户确认过的美术文件在 update 时冲突。git 不管它，
    // 更新照常做完，冲突留在工作副本里交给冲突列表
    let fx = hybrid_with_colleague();
    write(&fx, "Art/x.psd", "psd-local\n");
    fx.colleague_commits("Art/x.psd", "psd-server\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    let e = expect(&fx);

    let out = run_sync_in(&fx.wc_str(), &e).unwrap();

    assert_update_finished(&fx, out, 3);
    assert_eq!(svn_status_cols(&fx, "Art/x.psd").chars().next(), Some('C'));
}

#[test]
fn a_property_conflict_outside_git_no_longer_rolls_back() {
    // PR #49 review 第三轮 #4（实测）：属性冲突时 update 退出 0，节点是
    // `props="conflicted"`。以前回退；设计 2026-11-28 起照常做完，冲突留给冲突列表
    let fx = hybrid_with_colleague();
    svn_fixtures::svn_cmd(&fx.wc(), &["propset", "p", "v-local", "Art/x.psd"]);
    svn_fixtures::svn_cmd(&fx.wc2(), &["update", "--non-interactive"]);
    svn_fixtures::svn_cmd(&fx.wc2(), &["propset", "p", "v-server", "Art/x.psd"]);
    svn_fixtures::svn_cmd(&fx.wc2(), &["commit", "-m", "prop", "--non-interactive"]);
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    let e = expect(&fx);

    let out = run_sync_in(&fx.wc_str(), &e).unwrap();

    assert_update_finished(&fx, out, 3);
    assert_eq!(svn_status_cols(&fx, "Art/x.psd").chars().nth(1), Some('C'));
}

#[test]
fn a_conflict_on_a_non_code_file_inside_the_whitelist_is_let_through() {
    // 白名单目录里扩展名不在列表中的文件（.prefab、.meta、图片）同样不归 git 管。
    // 基线树里不能出现它，冲突标记更不能
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/ui.png", "p1\n");
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    write(&fx, "Code/ui.png", "p-local\n");
    fx.colleague_commits("Code/ui.png", "p-server\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    let e = expect(&fx);

    let out = run_sync_in(&fx.wc_str(), &e).unwrap();

    assert_update_finished(&fx, out, 4);
    assert_eq!(
        svn_status_cols(&fx, "Code/ui.png").chars().next(),
        Some('C')
    );
    assert_eq!(
        git(&fx, &["ls-tree", "-r", "--name-only", "svn/base"]),
        "Code/A.cs\nCode/B.cs",
        "基线树里只有 W-file"
    );
}

/// 本地与同事在同一个目录上改同一个属性：update 之后是目录属性冲突。
fn property_conflict_on(fx: &SvnFixture, dir: &str) {
    svn_fixtures::svn_cmd(&fx.wc(), &["propset", "p", "v-local", dir]);
    svn_fixtures::svn_cmd(&fx.wc2(), &["update", "--non-interactive"]);
    svn_fixtures::svn_cmd(&fx.wc2(), &["propset", "p", "v-server", dir]);
    svn_fixtures::svn_cmd(&fx.wc2(), &["commit", "-m", "prop", "--non-interactive"]);
}

#[test]
fn a_property_conflict_above_the_whitelist_still_rolls_back() {
    // 设计 2026-11-28 §1：目录上的属性可能改变哪些文件受 SVN 管理（svn:externals、svn:ignore），
    // 碰到白名单的（这里是白名单的上级、工作副本根）不放过（2026-12-05 §5.1）。同时有一个可放行的
    // 文件冲突时，文案把两类分开列
    let fx = hybrid_with_colleague();
    write(&fx, "Art/x.psd", "psd-local\n");
    fx.colleague_commits("Art/x.psd", "psd-server\n");
    property_conflict_on(&fx, ".");
    write(&fx, "Code/B.cs", "b-wip\n");
    let e = expect(&fx);

    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();

    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    let (refused, kept) = err
        .message
        .split_once("一起留下")
        .unwrap_or_else(|| panic!("文案要分两组：{}", err.message));
    assert!(refused.contains("TortoiseSVN"), "{}", err.message);
    assert!(
        refused.contains("目录冲突"),
        "按实际种类说：{}",
        err.message
    );
    assert!(!refused.contains("Art/x.psd"), "{}", err.message);
    assert!(kept.contains("Art/x.psd"), "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 1, "基线不推进");
    assert_eq!(phase(&fx), None);
}

#[test]
fn a_property_conflict_on_a_directory_outside_the_whitelist_lets_the_update_finish() {
    // 设计 §5.1：`svn:externals` 的目标只能在本目录之下，白名单外的目录影响不到白名单
    let fx = hybrid_with_colleague();
    property_conflict_on(&fx, "Art");
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-wip\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 3 });

    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn a_conflict_on_a_gitignore_still_rolls_back() {
    // 独立 review：`.gitignore` / `.gitattributes` 的扩展名不在列表里，却决定哪些是 W-file、行尾怎么归一。
    // 带冲突标记放过去的话，S6–S7 按两边规则的混合录基线，不报任何错
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Art/.gitignore", "*.tmp\n");
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    write(&fx, "Art/.gitignore", "*.tmp\n*.mine-rule\n");
    fx.colleague_commits("Art/.gitignore", "*.tmp\n*.theirs-rule\n");
    write(&fx, "Code/B.cs", "b-wip\n");

    let err = run_sync_in(&fx.wc_str(), &expect(&fx)).unwrap_err();

    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    assert!(err.message.contains("Art/.gitignore"), "{}", err.message);
    assert_eq!(baseline_rev(&fx), 2, "基线不推进");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn the_next_update_is_refused_until_the_conflict_is_resolved() {
    // 设计 §2.2：冲突还在时 svn 会跳过它、让它停在旧 revision（预研 §5.2 实测），所以预检照旧拒绝，
    // 文案指向 jkk 的冲突列表
    let fx = hybrid_with_colleague();
    write(&fx, "Art/x.psd", "psd-local\n");
    fx.colleague_commits("Art/x.psd", "psd-server\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-wip\n");
    sync(&fx);
    fx.colleague_commits("Code/A.cs", "a3\n");

    let err = preview_sync_in(&fx.wc_str()).unwrap_err();

    assert_eq!(err.code, "sync_in_svn_conflicted", "{}", err.message);
    assert!(err.message.contains("Art/x.psd"), "{}", err.message);
    assert!(err.message.contains("SVN 冲突列表"), "{}", err.message);
}

#[cfg(windows)]
#[test]
fn a_file_held_open_during_checkout_is_named_and_rolled_back() {
    // Review Focus 2 / A15：Unity 式的 share=Read 占用下，git checkout 退出 0
    // 却没把文件写进去。必须指名文件、回到原分支
    use std::os::windows::fs::OpenOptionsExt;
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-local\n");
    commit(&fx, "local B"); // 切到 svn/base 必须改写 B.cs
    write(&fx, "Code/New.cs", "wip\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let e = expect(&fx);

    const FILE_SHARE_READ: u32 = 0x1;
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(fx.wc().join("Code/B.cs"))
        .unwrap();
    let r = run_sync_in(&fx.wc_str(), &e);
    drop(held);

    let err = r.unwrap_err();
    assert_eq!(err.code, "sync_in_checkout_failed");
    assert!(err.message.contains("Code/B.cs"), "{}", err.message);
    assert!(err.message.contains("已回到分支 `work`"), "{}", err.message);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(&fx, "Code/B.cs"), "b-local\n");
    assert_eq!(read(&fx, "Code/New.cs"), "wip\n");
    assert_eq!(phase(&fx), None);
}

/// 同事在 wc2 里删掉一个路径并提交。
fn colleague_deletes(fx: &SvnFixture, rel: &str) {
    svn_fixtures::svn_cmd(&fx.wc2(), &["update", "--non-interactive"]);
    svn_fixtures::svn_cmd(&fx.wc2(), &["delete", rel, "--non-interactive"]);
    svn_fixtures::svn_cmd(
        &fx.wc2(),
        &["commit", "-m", &format!("del {rel}"), "--non-interactive"],
    );
}

/// 这条路径在 SVN 看来是树冲突。
fn tree_conflicted(fx: &SvnFixture, rel: &str) -> bool {
    let xml =
        app_lib::engine::svn_cli::run_svn(&fx.wc_str(), &["status", "--xml", "--", rel]).unwrap();
    xml.contains("tree-conflicted=\"true\"")
}

#[test]
fn a_tree_conflict_outside_the_whitelist_lets_the_update_finish() {
    // 设计 2026-12-05 §5.1（2026-12-05 现场）：白名单外的文件本地改过、服务器删了。它不进基线，
    // S6–S11 碰不到它，更新照常做完，冲突留给 TortoiseSVN。必测 #9 的初衷（树冲突的 `item` 不是
    // `conflicted`，只看 item 会漏）不变：它仍被读成冲突，只是不卡更新
    let fx = hybrid_with_colleague();
    write(&fx, "Art/x.psd", "psd-local\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    colleague_deletes(&fx, "Art/x.psd");
    write(&fx, "Code/B.cs", "b-wip\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 3 });

    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 3, "基线推进");
    assert_eq!(phase(&fx), None);
    assert_eq!(read(&fx, "Art/x.psd"), "psd-local\n", "本地改动还在");
    assert!(tree_conflicted(&fx, "Art/x.psd"), "冲突留在工作副本里");
}

#[test]
fn a_tree_conflict_on_a_directory_outside_the_whitelist_lets_the_update_finish() {
    // 服务器删了整个旧模块，你改过里面的文件：目录上的树冲突，同样不卡更新
    let fx = hybrid_with_colleague();
    write(&fx, "Art/x.psd", "psd-local\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    colleague_deletes(&fx, "Art");
    write(&fx, "Code/B.cs", "b-wip\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 3 });

    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 3);
    assert_eq!(phase(&fx), None);
    assert!(tree_conflicted(&fx, "Art"));
}

/// 先让 `Code/x.psd`（白名单内、不是 W-file）进到服务器和 wc1 里，基线停在 r2。
fn with_non_w_file_in_whitelist(fx: &SvnFixture) {
    fx.colleague_commits("Code/x.psd", "psd1\n");
    assert_eq!(sync(fx), SyncInOutcome::Done { new_rev: 2 });
}

#[test]
fn a_tree_conflict_in_the_whitelist_keeps_the_record_when_git_files_were_updated() {
    // 白名单内的树冲突仍然停下（设计 §5.1，未决 1）；同一次 update 还把 A.cs 换成了新版：回原分支
    // 会把它写回旧内容（2026-11-27 现场第 ③ 条的同一形状），所以不回退，解决后「继续」
    let fx = hybrid_with_colleague();
    with_non_w_file_in_whitelist(&fx);
    write(&fx, "Code/x.psd", "psd-local\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    colleague_deletes(&fx, "Code/x.psd");
    write(&fx, "Code/B.cs", "b-wip\n");
    let e = expect(&fx);

    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    assert!(err.message.contains("Code/x.psd"), "{}", err.message);
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(err.message.contains("「继续」"), "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n", "服务器内容没被写回旧版");
    assert_svn_clean(&fx, "Code/A.cs");
    assert_eq!(baseline_rev(&fx), 2, "基线不推进");
    assert_eq!(phase(&fx), Some(Phase::Stashed), "记录留给「继续」");
}

/// 停在白名单内的树冲突上（上一条测试的现场），A.cs 已经是服务器新版。
fn stranded_on_a_tree_conflict(fx: &SvnFixture) {
    with_non_w_file_in_whitelist(fx);
    write(fx, "Code/x.psd", "psd-local\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    colleague_deletes(fx, "Code/x.psd");
    write(fx, "Code/B.cs", "b-wip\n");
    let err = run_sync_in(&fx.wc_str(), &expect(fx)).unwrap_err();
    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    assert_eq!(git(fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
}

#[test]
fn nothing_is_reported_while_stranded_if_nobody_touched_a_git_file() {
    let fx = hybrid_with_colleague();
    stranded_on_a_tree_conflict(&fx);
    assert_eq!(stranded_edits(&fx.wc_str()).unwrap(), Vec::<String>::new());
}

#[test]
fn a_git_file_edited_while_stranded_is_named_and_continue_says_why() {
    // 设计 2026-12-05 §5.5（2026-12-05 第二次停住）：恢复框开着时另一个程序改了 git 管的文件。
    // 原来「继续」走 S4 → 回退，而回退第一步是同一个判定，必然失败，报的却是「体检基线」「重建基线」
    let fx = hybrid_with_colleague();
    stranded_on_a_tree_conflict(&fx);
    write(&fx, "Code/A.cs", "edited-by-agent\n");

    assert_eq!(stranded_edits(&fx.wc_str()).unwrap(), vec!["Code/A.cs"]);

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_edited_while_stranded", "{}", err.message);
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(err.message.contains("Revert"), "{}", err.message);
    assert!(err.message.contains("「继续」"), "{}", err.message);
    assert!(!err.message.contains("体检基线"), "{}", err.message);
    assert!(
        !err.message.contains("回到原分支也没成功"),
        "{}",
        err.message
    );
    assert_eq!(
        read(&fx, "Code/A.cs"),
        "edited-by-agent\n",
        "一个字节都没覆盖"
    );
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "svn/base");
    assert_eq!(phase(&fx), Some(Phase::Stashed), "记录留着");
    assert_eq!(our_stashes(&fx), 1, "WIP 还在");
}

#[test]
fn after_revert_and_resolve_continue_finishes() {
    let fx = hybrid_with_colleague();
    stranded_on_a_tree_conflict(&fx);
    write(&fx, "Code/A.cs", "edited-by-agent\n");
    assert!(continue_sync(&fx.wc_str()).is_err());

    // 用户照着做：Revert 被改的文件；树冲突在 TortoiseSVN 里保留本地
    svn_fixtures::svn_cmd(&fx.wc(), &["revert", "Code/A.cs"]);
    svn_fixtures::svn_cmd(&fx.wc(), &["resolve", "--accept", "working", "Code/x.psd"]);
    assert_eq!(stranded_edits(&fx.wc_str()).unwrap(), Vec::<String>::new());

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 4 }
    );
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(phase(&fx), None);
}

#[test]
fn continue_after_a_crash_before_s3_still_reports_a_stale_baseline() {
    // 独立 review L1：压完 stash 就退出（HEAD 还在 work），「继续」时 S3 是本进程刚切的，
    // 磁盘上被跟踪的内容全是 git 写的。S4 不干净只能是基线记错了，不是「停住期间别的程序改了」
    let fx = hybrid_with_colleague();
    let root = fx.wc_str();
    let old = git(&fx, &["rev-parse", "svn/base"]);
    let idx = TempIndex::from_head(&root).unwrap();
    idx.replace_blob(&root, "Code/A.cs", b"lie\n").unwrap();
    let tree = idx.write_tree(&root).unwrap();
    let t = parse_trailer(&git(&fx, &["log", "-1", "--format=%B", "svn/base"])).unwrap();
    let lie = create_baseline_commit(&root, &tree, Some(&old), &(&t).into()).unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &lie, &old]);
    write(&fx, "Code/B.cs", "b-wip\n");
    s1(&fx, "op-crash-before-s3");
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");

    let err = continue_sync(&root).unwrap_err();
    assert_eq!(err.code, "sync_in_baseline_stale", "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n", "WIP 放回来了");
    assert_eq!(phase(&fx), None);
}

#[test]
fn nothing_is_reported_while_an_abort_is_half_done_or_a_sync_is_running() {
    // 独立 review M2 / L3：「放弃」走了一半时磁盘上与 BASE 不同的是 jkk 自己写的；同步进行中
    // （锁着）时 svn 正在改文件。两种都不能报成「别的程序改的」
    let fx = hybrid_with_colleague();
    stranded_on_a_tree_conflict(&fx);
    write(&fx, "Code/A.cs", "written-by-git\n");
    assert_eq!(
        stranded_edits(&fx.wc_str()).unwrap(),
        vec!["Code/A.cs"],
        "前提：不拦时会报"
    );

    let mut j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    let original = j.clone();
    j.kept_server = vec![KeptFile {
        path: "Code/A.cs".into(),
        blob: None,
    }];
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    assert_eq!(
        stranded_edits(&fx.wc_str()).unwrap(),
        Vec::<String>::new(),
        "kept_server"
    );

    j = original.clone();
    j.rolling_back = true;
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    assert_eq!(
        stranded_edits(&fx.wc_str()).unwrap(),
        Vec::<String>::new(),
        "rolling_back"
    );

    svn_journal::write(&fx.wc_str(), &original).unwrap();
    let _held = svn_lock::acquire(&fx.wc_str(), "other").unwrap();
    assert_eq!(
        stranded_edits(&fx.wc_str()).unwrap(),
        Vec::<String>::new(),
        "同步锁被持有"
    );
}

#[test]
fn stranded_edits_reports_nothing_when_not_stranded() {
    // 没有记录、或记录在但 HEAD 不在基线上（还在用户分支上）：不是恢复框的现场
    let fx = hybrid_with_colleague();
    write(&fx, "Code/A.cs", "wip\n");
    assert_eq!(stranded_edits(&fx.wc_str()).unwrap(), Vec::<String>::new());
}

#[test]
fn a_replaced_file_outside_the_whitelist_lets_the_update_finish() {
    // 本地改过、服务器删了又新加（`R +`）。同一形状放在白名单内时 S6–S7 报
    // `svn_dirty_replaced_with_history`、记录卡住（Task 0 第 3 项实测），白名单外必须碰不到它
    let fx = hybrid_with_colleague();
    write(&fx, "Art/x.psd", "psd-local\n");
    colleague_deletes(&fx, "Art/x.psd");
    fx.colleague_commits("Art/x.psd", "psd-new\n");
    fx.colleague_commits("Code/A.cs", "a2\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 4 });

    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Art/x.psd"), "psd-local\n");
    assert!(tree_conflicted(&fx, "Art/x.psd"));
    assert_eq!(
        check_sync(&fx.wc_str()).unwrap().verdict,
        SyncVerdict::InSync
    );
}

#[test]
fn an_unversioned_file_hit_by_an_incoming_add_outside_the_whitelist_lets_the_update_finish() {
    let fx = hybrid_with_colleague();
    write(&fx, "Art/y.psd", "y-local\n");
    fx.colleague_commits("Art/y.psd", "y-srv\n");
    fx.colleague_commits("Code/A.cs", "a2\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 3 });

    assert_eq!(read(&fx, "Art/y.psd"), "y-local\n", "本地那份还在");
    assert!(tree_conflicted(&fx, "Art/y.psd"));
    assert_eq!(phase(&fx), None);
}

#[test]
fn a_tree_conflict_in_the_whitelist_rolls_back_when_no_git_file_changed() {
    // 白名单内的树冲突、这次 update 没换任何 git 管的文件：照旧整次回退
    let fx = hybrid_with_colleague();
    with_non_w_file_in_whitelist(&fx);
    write(&fx, "Code/x.psd", "psd-local\n");
    colleague_deletes(&fx, "Code/x.psd");
    write(&fx, "Code/B.cs", "b-wip\n");
    let e = expect(&fx);

    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    assert!(err.message.contains("Code/x.psd"), "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 2, "基线不推进");
    assert_eq!(phase(&fx), None);
}

#[test]
fn a_tree_conflict_on_the_whitelist_root_itself_stops_the_update() {
    // 设计 §5.1（2026-12-06 修订）：白名单目录本身被服务器删掉，你改过里面的非 W 文件。
    // 路径「等于」白名单根，不在根之下也不是上级，漏判就会放行
    let fx = hybrid_with_colleague();
    with_non_w_file_in_whitelist(&fx);
    write(&fx, "Code/x.psd", "psd-local\n");
    colleague_deletes(&fx, "Code");
    let e = expect(&fx);

    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    // 卡住更新的恰好是根本身，不是根下某个文件：否则「在根之下」那条规则就能让它通过，「等于根」没测到
    // （独立 review L5）
    let stopping: Vec<String> = app_lib::engine::svn_conflict::list_conflicts(&fx.wc_str())
        .unwrap()
        .into_iter()
        .filter(|c| c.stops_update)
        .map(|c| c.path)
        .collect();
    assert_eq!(stopping, vec!["Code"]);
    assert_eq!(baseline_rev(&fx), 2, "基线不推进");
}

#[test]
fn only_the_conflicts_that_stop_the_update_are_named_as_refused() {
    // 白名单内外各一处树冲突：报错里要去 TortoiseSVN 的只有白名单内那一处，白名单外的不算卡住更新的原因
    let fx = hybrid_with_colleague();
    with_non_w_file_in_whitelist(&fx);
    write(&fx, "Code/x.psd", "psd-local\n");
    write(&fx, "Art/x.psd", "art-local\n");
    fx.colleague_commits("Code/A.cs", "a2\n");
    colleague_deletes(&fx, "Code/x.psd");
    colleague_deletes(&fx, "Art/x.psd");
    let e = expect(&fx);

    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    let refused = err.message.split("另有").next().unwrap();
    assert!(refused.contains("Code/x.psd"), "{}", err.message);
    assert!(!refused.contains("Art/x.psd"), "{}", err.message);
}

/// 10 行的文件内容，`edits` 里的行（从 1 数）换成给定文本。
///
/// 外部 update 的三方合并要有「不同的行」可合：单行文件上服务器与本地一改就是 svn 冲突，
/// 测不到本 Task 要测的「静默合并」。
fn ten_lines(tag: &str, edits: &[(usize, &str)]) -> String {
    (1..=10)
        .map(|i| match edits.iter().find(|(n, _)| *n == i) {
            Some((_, s)) => format!("{s}\n"),
            None => format!("{tag}{i}\n"),
        })
        .collect()
}

/// 先让同事把 A / B 换成 10 行的文件（r2、r3），再走一次正常更新，基线停在 r3。
fn with_ten_line_files(fx: &SvnFixture) {
    fx.colleague_commits("Code/A.cs", &ten_lines("a", &[]));
    fx.colleague_commits("Code/B.cs", &ten_lines("b", &[]));
    assert_eq!(sync(fx), SyncInOutcome::Done { new_rev: 3 });
}

/// diff 里真正的增删行（去掉 `+++` / `---` 文件头与 `@@` hunk 头）。
fn changed_lines(diff: &str) -> String {
    diff.lines()
        .filter(|l| {
            (l.starts_with('+') && !l.starts_with("+++"))
                || (l.starts_with('-') && !l.starts_with("---"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// TortoiseSVN 在项目根点 update 的等价物。
fn external_root_update(fx: &SvnFixture) {
    svn_fixtures::svn_cmd(
        &fx.wc(),
        &["update", "--accept", "postpone", "--non-interactive"],
    );
}

#[test]
fn an_external_root_update_is_taken_over_and_separated_again() {
    // 用户 2026-09-25 提的日常场景（计划 A16）：本地 2 个 commit + 未提交改动，
    // 早上在 TortoiseSVN 里对项目根点了 update
    let fx = hybrid_with_colleague();
    with_ten_line_files(&fx);
    write(&fx, "Code/A.cs", &ten_lines("a", &[(1, "a1-commit")]));
    commit(&fx, "c1");
    write(&fx, "Code/B.cs", &ten_lines("b", &[(1, "b1-commit")]));
    commit(&fx, "c2");
    write(
        &fx,
        "Code/A.cs",
        &ten_lines("a", &[(1, "a1-commit"), (9, "a9-wip")]),
    );
    write(
        &fx,
        "Code/B.cs",
        &ten_lines("b", &[(1, "b1-commit"), (9, "b9-wip")]),
    );
    write(&fx, "Code/New.cs", "new-wip\n");
    fx.colleague_commits("Code/A.cs", &ten_lines("a", &[(5, "a5-server")])); // r4
    external_root_update(&fx);

    // 前提：git 这一侧确实混在一起了——测的是真实形状，不是想象的形状
    let mixed = git(&fx, &["diff", "HEAD", "--", "Code/A.cs"]);
    assert!(
        mixed.contains("+a5-server") && mixed.contains("+a9-wip"),
        "{mixed}"
    );

    let p = preview_sync_in(&fx.wc_str()).unwrap();
    assert_eq!(
        (p.catch_up_rev, p.baseline_rev, p.target_rev),
        (Some(4), 3, 4)
    );
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 4 });

    assert_eq!(baseline_rev(&fx), 4);
    assert_eq!(
        git(&fx, &["rev-list", "--count", "svn/base..work"]),
        "2",
        "两个 commit 都在"
    );
    // 分开了：相对 HEAD 只剩自己没提交的；相对基线只剩自己提交的
    // 只看改动行：git 会把 hunk 前一行当「函数名」印进 `@@ … @@ a5-server` 头里，
    // 那是上下文，不是改动（2026-09-26 实测）
    let wip = changed_lines(&git(&fx, &["diff", "HEAD"]));
    assert!(wip.contains("+a9-wip") && wip.contains("+b9-wip"), "{wip}");
    assert!(
        !wip.contains("a5-server"),
        "服务器的改动不该再显示成本地修改：\n{wip}"
    );
    let committed = changed_lines(&git(&fx, &["diff", "svn/base", "HEAD"]));
    assert!(
        committed.contains("+a1-commit") && committed.contains("+b1-commit"),
        "{committed}"
    );
    assert!(
        !committed.contains("a5-server") && !committed.contains("wip"),
        "{committed}"
    );
    // 磁盘上三样都在
    assert_eq!(
        read(&fx, "Code/A.cs"),
        ten_lines("a", &[(1, "a1-commit"), (5, "a5-server"), (9, "a9-wip")])
    );
    assert_eq!(read(&fx, "Code/New.cs"), "new-wip\n");
    assert_eq!(
        check_sync(&fx.wc_str()).unwrap().verdict,
        SyncVerdict::InSync
    );
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn a_file_the_server_added_does_not_block_the_catch_up() {
    // 计划 A17：外部 update 带来的新文件 git 视为未跟踪，S1 的 -u 把它收进 stash；
    // 基线跟上之后它又作为已跟踪文件回到磁盘。三处同一个 blob，不能停在 StashBlocked
    let fx = hybrid_with_colleague();
    write(&fx, "Code/B.cs", "b-wip\n");
    fx.colleague_commits("Code/S.cs", "server-new\n"); // r2
    external_root_update(&fx);
    assert_eq!(
        git(&fx, &["status", "--porcelain", "--", "Code/S.cs"]),
        "?? Code/S.cs",
        "前提"
    );

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(read(&fx, "Code/S.cs"), "server-new\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(
        git(&fx, &["status", "--porcelain"]),
        "M Code/B.cs",
        "S.cs 已被基线跟踪、与 HEAD 一致"
    );
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn a_catch_up_then_continues_to_a_newer_server_revision() {
    // 外部 update 到 r4 之后同事又提交了 r5：先跟上 r4，再照常更新到 r5
    let fx = hybrid_with_colleague();
    with_ten_line_files(&fx);
    write(&fx, "Code/B.cs", &ten_lines("b", &[(9, "b9-wip")]));
    fx.colleague_commits("Code/A.cs", &ten_lines("a", &[(5, "a5-server")])); // r4
    external_root_update(&fx);
    fx.colleague_commits(
        "Code/A.cs",
        &ten_lines("a", &[(5, "a5-server"), (7, "a7-server")]),
    ); // r5

    let p = preview_sync_in(&fx.wc_str()).unwrap();
    assert_eq!((p.catch_up_rev, p.target_rev), (Some(4), 5));
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 5 });
    assert_eq!(
        read(&fx, "Code/A.cs"),
        ten_lines("a", &[(5, "a5-server"), (7, "a7-server")])
    );
    assert_eq!(git(&fx, &["diff", "HEAD", "--name-only"]), "Code/B.cs");
    // 基线链上 r4 与 r5 各有一个 commit：接管录的 r4 是 S7 的父提交
    let revs: Vec<u64> = git(&fx, &["log", "--format=%H", "-3", "svn/base"])
        .lines()
        .map(|oid| {
            parse_trailer(&git(&fx, &["log", "-1", "--format=%B", oid]))
                .unwrap()
                .rev
        })
        .collect();
    assert_eq!(revs, vec![5, 4, 3]);
}

#[test]
fn an_external_update_next_to_my_own_edit_stops_as_a_stash_conflict_without_losing_anything() {
    // 2026-09-25 实测：服务器改第 5 行、我没提交的改动在第 6 行时，svn 的三方合并静默
    // 成功，而 git stash apply 把相邻行当成冲突。结局是 StashConflict：内容都在、备份保留
    let fx = hybrid_with_colleague();
    with_ten_line_files(&fx);
    write(&fx, "Code/A.cs", &ten_lines("a", &[(6, "a6-wip")]));
    fx.colleague_commits("Code/A.cs", &ten_lines("a", &[(5, "a5-server")])); // r4
    external_root_update(&fx);
    assert_eq!(
        read(&fx, "Code/A.cs"),
        ten_lines("a", &[(5, "a5-server"), (6, "a6-wip")]),
        "前提：svn 静默合并成功"
    );

    match sync(&fx) {
        SyncInOutcome::StashConflict { files, .. } => {
            assert_eq!(files, vec!["Code/A.cs".to_string()])
        }
        o => panic!("相邻行应当是 stash 冲突：{o:?}"),
    }
    assert_eq!(baseline_rev(&fx), 4, "基线已经跟上，冲突发生在它之后");
    let a = read(&fx, "Code/A.cs");
    assert!(
        a.contains("a5-server") && a.contains("a6-wip"),
        "两边都在：\n{a}"
    );
    assert_eq!(our_stashes(&fx), 1, "原始备份还在");
    assert_eq!(phase(&fx), Some(Phase::ApplyingStash));
}

#[test]
fn a_catch_up_is_refused_when_the_branch_moved_since_the_preview() {
    // 接管会移动基线指针，所以锁内复核必须在它**之前**：确认之后分支被动过就一个字节都不动
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    svn_fixtures::svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let e = expect(&fx);
    let base = git(&fx, &["rev-parse", "svn/base"]);
    write(&fx, "Code/B.cs", "b-late\n");
    commit(&fx, "committed after preview");
    let err = run_sync_in(&fx.wc_str(), &e).unwrap_err();
    assert_eq!(err.code, "sync_in_state_changed");
    assert_eq!(git(&fx, &["rev-parse", "svn/base"]), base, "基线没被接管");
    assert_eq!(phase(&fx), None);
}

// —— 从混合版本基线出发（计划 Task 5，分析 §6.7）——

/// 在 wc1 里用 svn 直接提交 `Code/A.cs`、不 update：A.cs 在 r2，其余仍在 r1。
/// git 这一侧 A.cs 是一处未提交的改动（work 分支还是 r1 的内容）。
fn commit_a_without_update(fx: &SvnFixture) {
    write(fx, "Code/A.cs", "a-ext\n");
    svn_fixtures::svn_cmd(
        &fx.wc(),
        &[
            "commit",
            "-m",
            "external",
            "--non-interactive",
            "--",
            "Code/A.cs@",
        ],
    );
}

#[test]
fn sync_in_from_mixed_baseline_checks_out_zero_w_modifications() {
    // 分析 §11 第一条：基线是混合版本时，S3 `checkout svn/base` 之后磁盘就是各节点自己的
    // BASE，S4 的 W-file 修改数按构造为 0。不为 0 时 S4 报 sync_in_baseline_stale、整个回退
    let fx = hybrid_with_colleague();
    commit_a_without_update(&fx);
    let wc = fx.wc_str();
    app_lib::engine::svn_init::rebuild_baseline(&wc).unwrap();
    let map = read_base_map(&wc, "svn/base").unwrap();
    assert_eq!(
        (map.floor, map.revs.get("Code/A.cs").copied()),
        (1, Some(2)),
        "前提：基线是混合版本"
    );
    // 前提的另一半：基线树逐文件等于各节点的 BASE（磁盘干净、且与基线树相同），
    // 于是 checkout 之后 svn 不会看到修改
    assert_eq!(
        git(&fx, &["diff", "--name-only", "svn/base", "--", "Code"]),
        ""
    );
    fx.colleague_commits("Code/B.cs", "b-colleague\n"); // r3

    let p = preview_sync_in(&wc).unwrap();
    assert_eq!(
        p.catch_up_rev, None,
        "基线已经是混合版本、判定 InSync，不需要接管"
    );
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 3 });

    assert_eq!(baseline_rev(&fx), 3, "S5 归一之后写回旧格式 git-svn-id");
    assert!(read_base_map(&wc, "svn/base").unwrap().is_single());
    assert_eq!(read(&fx, "Code/A.cs"), "a-ext\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-colleague\n");
    assert_eq!(
        git(&fx, &["status", "--porcelain"]),
        "",
        "自己提交到 SVN 的改动已在基线里，不再显示成本地修改"
    );
    assert_eq!(check_sync(&wc).unwrap().verdict, SyncVerdict::InSync);
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn sync_in_catches_up_externally_advanced_then_updates() {
    // 计划 Task 5：A16 接管推广到任何 ExternallyAdvanced。只提交、不更新（非整体前进）
    // 改造前报 sync_in_out_of_sync；现在先把基线录成混合版本（floor 1、A.cs 在 r2），
    // 再照常更新到 r3
    let fx = hybrid_with_colleague();
    commit_a_without_update(&fx);
    fx.colleague_commits("Code/B.cs", "b-colleague\n"); // r3
    let wc = fx.wc_str();
    let base0 = git(&fx, &["rev-parse", "svn/base"]);

    let p = preview_sync_in(&wc).unwrap();
    assert_eq!(
        (p.catch_up_rev, p.baseline_rev, p.target_rev),
        (Some(1), 1, 3)
    );
    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 3 });

    assert_eq!(baseline_rev(&fx), 3);
    // 基线链：r3 ← 接管录的混合基线 ← 初始 r1
    let caught = git(&fx, &["rev-parse", "svn/base^"]);
    let mixed = read_base_map(&wc, &caught).unwrap();
    assert_eq!((mixed.floor, mixed.revs.len()), (1, 1), "{mixed:?}");
    assert_eq!(git(&fx, &["rev-parse", "svn/base^^"]), base0);
    assert_eq!(read(&fx, "Code/A.cs"), "a-ext\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-colleague\n");
    assert_eq!(git(&fx, &["status", "--porcelain"]), "");
    assert_eq!(check_sync(&wc).unwrap().verdict, SyncVerdict::InSync);
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

// —— S8 切回原分支没切干净（2c 独立 review C1）——

/// 停在 `baseline-ready`、HEAD 已在 `work` 上，但 `Code/B.cs` 还是基线的字节。
///
/// 这就是 A15 实测的 L1 形状发生在 S8：文件被 Unity 以 share=Read 占着时
/// `git checkout work` 退出 0、HEAD 已切走，那个文件却没写进去。这里不真的去占
/// 文件（那只在 Windows 上造得出），直接造出 checkout 之后的磁盘状态。
///
/// 你在 `work` 上提交过 `B.cs = b-local`；未提交的改动是一个新文件 `New.cs`。
fn s8_left_baseline_bytes(fx: &SvnFixture, opid: &str, residue: &str) -> Journal {
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(fx, "Code/B.cs", "b-local\n");
    commit(fx, "local B");
    write(fx, "Code/New.cs", "wip-new\n");
    let mut j = s5(fx, opid);
    let (tree, c) = built_commit(fx, &j, None);
    let old = j.baseline_oid_before.clone().unwrap();
    git(fx, &["update-ref", "refs/heads/svn/base", &c, &old]); // S7 发布
    git(fx, &["read-tree", "svn/base"]); // S7 索引对齐
    git(fx, &["checkout", "-q", "work"]); // S8
    write(fx, "Code/B.cs", residue); // checkout 没写进去的那个文件
    j.phase = Phase::BaselineReady;
    j.capture_tree = Some(tree);
    j.new_baseline_oid = Some(c);
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    j
}

/// 第 75 号 issue M5：S8 切回原分支没切干净时，报错要说下一步。此时基线已经发布、记录保留，
/// 用户能做的是关掉占着文件的程序再点「继续」，或者「放弃」。
#[cfg(windows)]
#[test]
fn a_failed_s8_says_what_to_do_next() {
    use std::os::windows::fs::OpenOptionsExt;
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-local\n");
    commit(&fx, "local B"); // 切回 work 必须改写 B.cs
    write(&fx, "Code/New.cs", "wip-new\n");
    let mut j = s5(&fx, "op-s8held");
    let (tree, c) = built_commit(&fx, &j, None);
    let old = j.baseline_oid_before.clone().unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &c, &old]); // S7 发布
    git(&fx, &["read-tree", "svn/base"]); // S7 索引对齐
    j.phase = Phase::BaselineReady;
    j.capture_tree = Some(tree);
    j.new_baseline_oid = Some(c);
    svn_journal::write(&fx.wc_str(), &j).unwrap();

    const FILE_SHARE_READ: u32 = 0x1;
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(fx.wc().join("Code/B.cs"))
        .unwrap();
    let r = continue_sync(&fx.wc_str());
    drop(held);

    let err = r.unwrap_err();
    assert_eq!(err.code, "sync_in_checkout_failed", "{}", err.message);
    assert!(err.message.contains("Code/B.cs"), "{}", err.message);
    assert!(
        err.message.ends_with(
            "基线已经更新到 r2，记录已保留。关掉占着文件的程序之后，点顶部横幅上的「继续」\
             接着把分支重放上去；不想更新了就点「放弃」回到更新前。"
        ),
        "{}",
        err.message
    );
    assert_eq!(phase(&fx), Some(Phase::BaselineReady));

    // 照着做：程序关掉之后「继续」能走完
    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(read(&fx, "Code/B.cs"), "b-local\n");
    assert_eq!(read(&fx, "Code/New.cs"), "wip-new\n");
}

#[test]
fn continue_after_s8_left_baseline_bytes_does_not_revert_my_commit() {
    // review 实测：`rebase.autoStash=true` 时 rebase 把残留收起、重放、再放回，退出 0，
    // 结局报 Done——磁盘上却是不含你那笔提交的内容。显式打开它，让测试不随开发机配置变化
    let fx = hybrid_with_colleague();
    s8_left_baseline_bytes(&fx, "op-s8c", "b1\n");
    git(&fx, &["config", "rebase.autoStash", "true"]);

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 2 }
    );
    assert_eq!(
        read(&fx, "Code/B.cs"),
        "b-local\n",
        "你提交过的内容在磁盘上"
    );
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
    assert_eq!(read(&fx, "Code/New.cs"), "wip-new\n");
    assert_eq!(
        git(&fx, &["status", "--porcelain", "--", "Code/B.cs"]),
        "",
        "B.cs 与 HEAD 一致，不显示成「撤销提交」的本地修改"
    );
}

#[test]
fn abort_after_s8_left_baseline_bytes_does_not_revert_my_commit() {
    let fx = hybrid_with_colleague();
    let j = s8_left_baseline_bytes(&fx, "op-s8a", "b1\n");

    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), j.orig_head.unwrap());
    assert_eq!(read(&fx, "Code/B.cs"), "b-local\n");
    assert_eq!(read(&fx, "Code/New.cs"), "wip-new\n");
    assert_eq!(git(&fx, &["status", "--porcelain", "--", "Code/B.cs"]), "");
}

#[test]
fn the_record_says_head_may_have_left_the_branch_once_s3_starts() {
    // PR #49 review #2 的前提：`leftOrig` 必须由 S3 自己在 checkout 之前落盘
    let fx = hybrid_with_colleague();
    rebase_conflict(&fx);
    let j = svn_journal::read(&fx.wc_str()).unwrap().unwrap();
    assert!(j.left_orig);
}

#[test]
fn abort_without_wip_does_not_skip_what_a_rollback_left_behind() {
    // PR #49 review #2：没有可压的改动时 phase 一路是 `stashed`、stashOid 为空。
    // S4 / S5 失败回退，那次 checkout 退出 0 却留下了基线的 B.cs，回退本身报错、
    // 记录保留。之后点「放弃」：HEAD 已在原分支上，原先残留比对被整个跳过，
    // 结局报「已放回」，磁盘上却是撤掉了你那笔提交的内容
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-local\n");
    commit(&fx, "local B");
    let mut j = s1(&fx, "op-nowip");
    assert!(j.stash_oid.is_none(), "没有 WIP");
    j.left_orig = true; // S3 写的（上一条测试守着）
    svn_journal::write(&fx.wc_str(), &j).unwrap();
    git(&fx, &["checkout", "-q", "svn/base"]);
    git(&fx, &["checkout", "-q", "work"]);
    write(&fx, "Code/B.cs", "b1\n"); // 回退那次 checkout 没写进去

    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(
        read(&fx, "Code/B.cs"),
        "b-local\n",
        "你提交过的内容在磁盘上"
    );
    assert_eq!(git(&fx, &["status", "--porcelain", "--", "Code/"]), "");
    assert_eq!(phase(&fx), None);
}

/// 服务器这次新增了 `Code/N.cs`；S8 切回 `work` 时它没被删掉（Unity 刚导入、正占着），
/// 作为未跟踪文件留在原分支上。`tracked_changes` 只看被跟踪的文件，看不见它。
fn s8_left_a_server_added_file(fx: &SvnFixture, opid: &str, bytes: &str) -> Journal {
    fx.colleague_commits("Code/N.cs", "n-server\n");
    let j = s8_left_baseline_bytes(fx, opid, "b-local\n");
    assert!(
        !fx.wc().join("Code/N.cs").exists(),
        "S8 正常时 git 会删掉它"
    );
    write(fx, "Code/N.cs", bytes);
    j
}

#[test]
fn continue_after_s8_left_a_server_added_file_behind() {
    // PR #49 review #7（实测 git 行为）：同名未跟踪文件即使内容相同也会挡住 S9 的
    // checkout，rebase 启动就失败。它是新基线里原样存着的字节，删掉不丢任何东西
    let fx = hybrid_with_colleague();
    s8_left_a_server_added_file(&fx, "op-n", "n-server\n");

    assert_eq!(
        continue_sync(&fx.wc_str()).unwrap(),
        SyncInOutcome::Done { new_rev: 3 }
    );
    assert_eq!(read(&fx, "Code/N.cs"), "n-server\n", "S9 之后由 git 写回");
    assert_eq!(read(&fx, "Code/B.cs"), "b-local\n");
    assert_eq!(read(&fx, "Code/New.cs"), "wip-new\n");
    assert_eq!(git(&fx, &["status", "--porcelain", "--", "Code/N.cs"]), "");
}

#[test]
fn abort_after_s8_left_a_server_added_file_behind() {
    let fx = hybrid_with_colleague();
    let j = s8_left_a_server_added_file(&fx, "op-na", "n-server\n");

    assert_eq!(abort_sync(&fx.wc_str()).unwrap(), SyncInOutcome::Aborted);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), j.orig_head.unwrap());
    assert!(
        !fx.wc().join("Code/N.cs").exists(),
        "与一次切干净的 checkout 相同：原分支上没有这个文件"
    );
    assert_eq!(read(&fx, "Code/New.cs"), "wip-new\n");
}

#[test]
fn a_leftover_whose_bytes_are_not_the_baseline_is_not_deleted() {
    let fx = hybrid_with_colleague();
    s8_left_a_server_added_file(&fx, "op-nx", "someone-else\n");

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_unsafe_to_return", "{}", err.message);
    assert!(err.message.contains("Code/N.cs"), "{}", err.message);
    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_unsafe_to_return", "{}", err.message);
    assert_eq!(read(&fx, "Code/N.cs"), "someone-else\n", "一个字节都没动");
    assert_eq!(phase(&fx), Some(Phase::BaselineReady));
}

#[cfg(windows)]
#[test]
fn a_file_that_checkout_could_not_delete_is_named_and_rolled_back() {
    // PR #49 review #7 的源头：你提交过的新文件在 S3 切到基线时被占着删不掉，
    // checkout 退出 0，文件作为未跟踪文件留在基线分支上。原先 A15 只核对被跟踪的文件
    use std::os::windows::fs::OpenOptionsExt;
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/Mine.cs", "mine\n");
    git(&fx, &["add", "Code/Mine.cs"]);
    commit(&fx, "add Mine");
    write(&fx, "Code/B.cs", "b-wip\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);
    let e = expect(&fx);

    const FILE_SHARE_READ: u32 = 0x1;
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(fx.wc().join("Code/Mine.cs"))
        .unwrap();
    let r = run_sync_in(&fx.wc_str(), &e);
    drop(held);

    let err = r.unwrap_err();
    assert_eq!(err.code, "sync_in_checkout_failed", "{}", err.message);
    assert!(err.message.contains("Code/Mine.cs"), "{}", err.message);
    assert!(err.message.contains("已回到分支 `work`"), "{}", err.message);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(&fx, "Code/Mine.cs"), "mine\n");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 1);
    assert_eq!(phase(&fx), None);
}

#[test]
fn bytes_that_are_neither_the_branch_nor_the_baseline_are_not_overwritten() {
    // 残留不是基线的字节 ⇒ 不知道是谁改的，继续与放弃都不能覆盖
    let fx = hybrid_with_colleague();
    s8_left_baseline_bytes(&fx, "op-s8x", "edited-after-crash\n");

    let err = continue_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_unsafe_to_return", "{}", err.message);
    assert!(err.message.contains("Code/B.cs"), "{}", err.message);
    let err = abort_sync(&fx.wc_str()).unwrap_err();
    assert_eq!(err.code, "sync_in_unsafe_to_return", "{}", err.message);
    assert_eq!(
        read(&fx, "Code/B.cs"),
        "edited-after-crash\n",
        "一个字节都没覆盖"
    );
    assert_eq!(phase(&fx), Some(Phase::BaselineReady), "记录原样保留");
    assert_eq!(our_stashes(&fx), 1, "WIP 还在");
}

// —— 已 `svn add`、还没提交的新文件（2026-11-26 现场：sync_in_baseline_stale 误拦）——

fn svn_status(fx: &SvnFixture, rel: &str) -> String {
    let out = std::process::Command::new("svn")
        .current_dir(fx.wc())
        .args(["status", "--", rel])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).replace('\\', "/")
}

/// 在 `work` 上新建并提交 `rel`，再在 SVN 里 `svn add --parents`（可选挂 changelist）。
/// 现场形态：分支上的提交新建了文件，基线里没有它，SVN 里已添加未提交。
fn add_new_file_on_branch(fx: &SvnFixture, rel: &str, content: &str, changelist: Option<&str>) {
    let p = fx.wc().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, content).unwrap();
    git(fx, &["add", "--", rel]);
    git(fx, &["commit", "-qm", &format!("add {rel}")]);
    svn_fixtures::svn_cmd(&fx.wc(), &["add", "--parents", rel]);
    if let Some(cl) = changelist {
        svn_fixtures::svn_cmd(&fx.wc(), &["changelist", cl, rel]);
    }
}

#[test]
fn an_added_uncommitted_file_on_the_branch_survives_an_update() {
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    add_new_file_on_branch(&fx, "Code/New.cs", "new\n", Some("feature"));
    write(&fx, "Code/B.cs", "b-wip\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });

    assert_eq!(read(&fx, "Code/A.cs"), "a2\n", "服务器的改动到了磁盘上");
    assert_eq!(
        read(&fx, "Code/New.cs"),
        "new\n",
        "重放分支把新文件写回来了"
    );
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    let st = svn_status(&fx, "Code/New.cs");
    assert!(st.contains("A       Code/New.cs"), "仍是已添加：{st}");
    assert!(st.contains("feature"), "changelist 还在：{st}");
    assert_eq!(
        git(
            &fx,
            &["ls-tree", "--name-only", "svn/base", "--", "Code/New.cs"]
        ),
        "",
        "服务器上没有它，不能录进基线"
    );
    assert_eq!(baseline_rev(&fx), 2);
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn an_added_uncommitted_directory_on_the_branch_survives_an_update() {
    // 新目录里只有 git 管的文件：切到基线时 git 把整个目录删掉，SVN 看到的是「已添加的目录不见了」
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/A.cs", "a2\n");
    add_new_file_on_branch(&fx, "Code/Fresh/X.cs", "x\n", None);

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });

    assert_eq!(read(&fx, "Code/Fresh/X.cs"), "x\n");
    let st = svn_status(&fx, "Code/Fresh");
    assert!(st.contains("A       Code/Fresh"), "目录仍是已添加：{st}");
    let st = svn_status(&fx, "Code/Fresh/X.cs");
    assert!(
        st.contains("A       Code/Fresh/X.cs"),
        "文件仍是已添加：{st}"
    );
    assert_eq!(read(&fx, "Code/A.cs"), "a2\n");
}

/// 按「撞上」拒绝、而且什么都没动：还在 `work`、HEAD 不变、基线仍停在 `base_rev`、
/// 没有同步记录与 stash。新文件内容各用例自己查。
fn assert_refused_as_collision(
    fx: &SvnFixture,
    err: &app_lib::error::GitError,
    rel: &str,
    head: &str,
    base_rev: u64,
) {
    assert_eq!(err.code, "sync_in_added_collides", "{}", err.message);
    assert!(err.message.contains(rel), "{}", err.message);
    assert!(err.message.starts_with("这次没有更新"), "{}", err.message);
    assert_eq!(git(fx, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(baseline_rev(fx), base_rev, "基线没动");
    assert_eq!(phase(fx), None);
    assert_eq!(our_stashes(fx), 0);
}

#[test]
fn a_server_add_on_the_same_path_is_refused_before_anything_moves() {
    // 本地已添加未提交、服务器这次也新增了同一路径：S5 会把服务器那份写到磁盘、留下树冲突，
    // 回退时不敢覆盖它（fixture 实测），所以必须在预览里就拦下，什么都不动
    let fx = hybrid_with_colleague();
    add_new_file_on_branch(&fx, "Code/New.cs", "mine\n", None);
    fx.colleague_commits("Code/New.cs", "theirs\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);

    let err = preview_sync_in(&fx.wc_str()).unwrap_err();
    assert_refused_as_collision(&fx, &err, "Code/New.cs", &head, 1);
    assert_eq!(read(&fx, "Code/New.cs"), "mine\n");
    assert!(svn_status(&fx, "Code/New.cs").contains("A       Code/New.cs"));
}

#[test]
fn a_server_add_into_the_same_new_directory_is_refused() {
    // 独立 review 第 1 条：本地新目录 Code/X 下加 F.cs，服务器也新建了 Code/X（放的是 G.cs）。
    // F.cs 自己的 repos-status 是 none，只有目录是 added + added
    let fx = hybrid_with_colleague();
    add_new_file_on_branch(&fx, "Code/X/F.cs", "f\n", None);
    fx.colleague_commits("Code/X/G.cs", "g\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);

    let err = preview_sync_in(&fx.wc_str()).unwrap_err();
    assert_refused_as_collision(&fx, &err, "Code/X/F.cs", &head, 1);
    assert_eq!(read(&fx, "Code/X/F.cs"), "f\n");
}

#[test]
fn a_server_delete_of_the_parent_directory_is_refused() {
    // 独立 review 第 3 条：本地往白名单里的子目录 Code/S 加了新文件，服务器把 Code/S 删了
    let fx = hybrid_with_colleague();
    fx.colleague_commits("Code/S/K.cs", "k\n");
    assert_eq!(
        sync(&fx),
        SyncInOutcome::Done { new_rev: 2 },
        "先让 Code/S 进工作副本和基线"
    );
    add_new_file_on_branch(&fx, "Code/S/New.cs", "mine\n", None);
    let wc2 = fx.wc2();
    svn_fixtures::svn_cmd(&wc2, &["update", "--non-interactive"]);
    svn_fixtures::svn_cmd(&wc2, &["rm", "Code/S"]);
    svn_fixtures::svn_cmd(&wc2, &["commit", "-m", "rm Code/S", "--non-interactive"]);
    let head = git(&fx, &["rev-parse", "HEAD"]);

    let err = preview_sync_in(&fx.wc_str()).unwrap_err();
    assert_refused_as_collision(&fx, &err, "Code/S/New.cs", &head, 2);
    assert_eq!(read(&fx, "Code/S/New.cs"), "mine\n");
    assert_eq!(read(&fx, "Code/S/K.cs"), "k\n");
}

#[test]
fn a_server_add_next_to_a_local_add_in_an_existing_directory_is_not_refused() {
    // 反例：服务器只是往已有的 Code 里加了别的文件（Code 的 repos-status 是 modified），
    // 本地新加的文件在旁边，互不相干，照常更新
    let fx = hybrid_with_colleague();
    add_new_file_on_branch(&fx, "Code/New.cs", "mine\n", Some("feature"));
    fx.colleague_commits("Code/Other.cs", "other\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });
    assert_eq!(read(&fx, "Code/Other.cs"), "other\n");
    assert_eq!(read(&fx, "Code/New.cs"), "mine\n");
    let st = svn_status(&fx, "Code/New.cs");
    assert!(st.contains("A       Code/New.cs"), "{st}");
    assert!(st.contains("feature"), "{st}");
}

#[test]
fn an_added_file_already_gone_from_disk_still_counts_for_the_collision_check() {
    // 独立 review 第 2 条：svn add 之后文件已从磁盘删掉（wc missing、revision -1），
    // 服务器又新增了同一路径
    let fx = hybrid_with_colleague();
    add_new_file_on_branch(&fx, "Code/New.cs", "mine\n", None);
    std::fs::remove_file(fx.wc().join("Code/New.cs")).unwrap();
    fx.colleague_commits("Code/New.cs", "theirs\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);

    let err = preview_sync_in(&fx.wc_str()).unwrap_err();
    assert_refused_as_collision(&fx, &err, "Code/New.cs", &head, 1);
}

#[test]
fn a_server_add_after_confirmation_is_caught_by_the_in_lock_recheck() {
    // 独立 review 第 5 条：确认框弹出之后、点执行之前同事提交了同一路径。锁内复核重跑预检
    let fx = hybrid_with_colleague();
    add_new_file_on_branch(&fx, "Code/New.cs", "mine\n", None);
    let confirmed = expect(&fx);
    fx.colleague_commits("Code/New.cs", "theirs\n");
    let head = git(&fx, &["rev-parse", "HEAD"]);

    let err = run_sync_in(&fx.wc_str(), &confirmed).unwrap_err();
    assert_refused_as_collision(&fx, &err, "Code/New.cs", &head, 1);
    assert_eq!(read(&fx, "Code/New.cs"), "mine\n");
    assert!(!svn_lock::is_held(&fx.wc_str()), "锁已释放");
}

// —— 目录上的纯属性修改：目录没有内容，属性不进基线，不是「基线对不上」——

fn svn_prop(fx: &SvnFixture, name: &str, rel: &str) -> String {
    let out = std::process::Command::new("svn")
        .current_dir(fx.wc())
        .args(["propget", name, "--", rel])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn a_property_change_on_a_whitelisted_directory_does_not_stop_the_update() {
    let fx = hybrid_with_colleague();
    svn_fixtures::svn_cmd(&fx.wc(), &["propset", "svn:ignore", "*.tmp", "Code"]);
    fx.colleague_commits("Code/A.cs", "a2\n");
    write(&fx, "Code/B.cs", "b-wip\n");

    assert_eq!(sync(&fx), SyncInOutcome::Done { new_rev: 2 });

    assert_eq!(read(&fx, "Code/A.cs"), "a2\n", "服务器的改动到了磁盘上");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(
        svn_prop(&fx, "svn:ignore", "Code"),
        "*.tmp",
        "没提交的属性改动还在"
    );
    assert_eq!(baseline_rev(&fx), 2);
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn a_property_conflict_on_a_whitelisted_directory_rolls_back() {
    // S4 放过目录属性之后，与服务器撞上的由 S5 的冲突判定接住；回退时的核对也不能再被它拦下
    let fx = hybrid_with_colleague();
    property_conflict_on(&fx, "Code");
    write(&fx, "Code/B.cs", "b-wip\n");

    let err = run_sync_in(&fx.wc_str(), &expect(&fx)).unwrap_err();

    assert_eq!(err.code, "sync_in_update_conflict", "{}", err.message);
    assert_eq!(git(&fx, &["symbolic-ref", "--short", "HEAD"]), "work");
    assert_eq!(read(&fx, "Code/B.cs"), "b-wip\n");
    assert_eq!(baseline_rev(&fx), 1, "基线不推进");
    assert_eq!(phase(&fx), None);
    assert_eq!(our_stashes(&fx), 0);
}

#[test]
fn a_directory_property_change_does_not_hide_a_lying_file() {
    // 只放过目录自己那一条：同一目录里内容对不上的文件照旧拦下，清单里也只有它
    let fx = hybrid_with_colleague();
    let root = fx.wc_str();
    svn_fixtures::svn_cmd(&fx.wc(), &["propset", "svn:ignore", "*.tmp", "Code"]);
    let old = git(&fx, &["rev-parse", "svn/base"]);
    let idx = TempIndex::from_head(&root).unwrap();
    idx.replace_blob(&root, "Code/A.cs", b"lie\n").unwrap();
    let tree = idx.write_tree(&root).unwrap();
    let t = parse_trailer(&git(&fx, &["log", "-1", "--format=%B", "svn/base"])).unwrap();
    let lie = create_baseline_commit(&root, &tree, Some(&old), &(&t).into()).unwrap();
    git(&fx, &["update-ref", "refs/heads/svn/base", &lie, &old]);

    let err = run_sync_in(&root, &expect(&fx)).unwrap_err();

    assert_eq!(err.code, "sync_in_baseline_stale", "{}", err.message);
    assert!(err.message.contains("Code/A.cs"), "{}", err.message);
    assert!(
        !err.message.lines().any(|l| l.trim().ends_with("Code")),
        "目录不该列进来：{}",
        err.message
    );
}
