#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 跟进按 TortoiseSVN 钩子事件判定（C1h 计划 Task 5；分析 §6.13.3）。
//!
//! fixture 与 `svn_follow.rs` 相同：wc1 是「你」，wc2 是同事，「TortoiseSVN 提交」就是在 wc1
//! 里 `svn commit` 一个文件。钩子事件直接用 `write_event` 写进收件箱，健康状态用
//! `fault::pretend_hook_health` 注入：测试不读写注册表。
//!
//! 判定对照：事件说的与作者 + 快照推断（C1a）说的相反时，结论跟事件走，这样才证明事件真的
//! 被用上了。所以多数用例故意把「我的 SVN 用户名」设成别人，或者造一个旧规则会丢弃的形状。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_config::{read_config, write_config};
use app_lib::engine::svn_follow::fault;
use app_lib::engine::svn_follow::{
    follow, follow_auto, follow_with_disk, manual_follow, resume_follow, AutoFollowOutcome,
    ConflictDetail, DiskVerdict, Evidence, FollowOutcome, FollowReport,
};
use app_lib::engine::svn_follow_index::StageDecision;
use app_lib::engine::svn_follow_mark::{mark_path, read_mark, write_mark};
use app_lib::engine::svn_leak::Leak;
use app_lib::engine::svn_sync_in::{continue_sync, SyncInOutcome};
use app_lib::engine::tsvn_hook_cli::{parse_hook_args, run_hook};
use app_lib::engine::tsvn_hooks::HookHealth;
use app_lib::engine::tsvn_inbox::{inbox_dir, write_event, TsvnEvent, WarnedHunk};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use svn_fixtures::{hybrid_with_colleague, svn_cmd, SvnFixture};

const A: &str = "Code/A.cs";
const B: &str = "Code/B.cs";

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args).unwrap().trim().to_string()
}
fn oid(fx: &SvnFixture, rev: &str) -> String {
    git(fx, &["rev-parse", rev])
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    std::fs::write(fx.wc().join(rel), s).unwrap();
}
fn show(fx: &SvnFixture, spec: &str) -> String {
    git(fx, &["show", spec])
}
fn commit_all(fx: &SvnFixture, msg: &str) -> String {
    git(fx, &["add", "-A"]);
    git(fx, &["commit", "-qm", msg]);
    oid(fx, "HEAD")
}
fn youngest(fx: &SvnFixture) -> u64 {
    let out = Command::new("svnlook")
        .args(["youngest", &fx.repo().to_string_lossy()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}
fn tortoise_commit(fx: &SvnFixture, rel: &str) -> u64 {
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "tortoise", "--non-interactive", "--", rel],
    );
    youngest(fx)
}
fn svn_update(fx: &SvnFixture, rel: &str) {
    svn_cmd(&fx.wc(), &["update", "--non-interactive", "--", rel]);
}
fn set_me(fx: &SvnFixture, who: &str) {
    let mut cfg = read_config(&fx.wc_str()).unwrap();
    cfg.svn_user = Some(who.to_string());
    write_config(&fx.wc_str(), &cfg).unwrap();
}
/// file:// 下提交者就是系统用户：把「我」设成它，旧规则就会认为提交是我做的。
fn i_am_the_committer(fx: &SvnFixture) {
    let out = Command::new("svn")
        .current_dir(fx.wc())
        .args(["info", "--show-item", "last-changed-author", "--", A])
        .output()
        .unwrap();
    set_me(fx, String::from_utf8_lossy(&out.stdout).trim());
}
fn staged_blob(fx: &SvnFixture, rel: &str) -> String {
    show(fx, &format!(":{rel}"))
}

/// 快照写好后把它的时刻改成 `ms`：事件的时刻是测试自己定的，两者要在同一条时间轴上。
fn mark_at(fx: &SvnFixture, ms: i64) {
    write_mark(&fx.wc_str()).unwrap();
    let p = mark_path(&fx.wc_str());
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    v["atMs"] = serde_json::json!(ms);
    std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
}

fn event(fx: &SvnFixture, kind: &str, at_ms: i64, paths: &[&str], revision: Option<u64>) {
    write_event(
        &fx.wc_str(),
        &TsvnEvent {
            version: 1,
            kind: kind.to_string(),
            at_ms,
            paths: paths.iter().map(|p| p.to_string()).collect(),
            revision,
            error: None,
            warned: None,
            cleared: None,
        },
    )
    .unwrap();
}

/// 一次带钩子的 TortoiseSVN 提交：真提交，再写一对 Pre / Post。
fn hook_commit(fx: &SvnFixture, rel: &str, pre_ms: i64, post_ms: i64) -> u64 {
    event(fx, "pre_commit", pre_ms, &[rel], None);
    let r = tortoise_commit(fx, rel);
    event(fx, "post_commit", post_ms, &[rel], Some(r));
    r
}

fn healthy() -> fault::Armed {
    fault::pretend_hook_health(HookHealth::Healthy { block_leaks: true })
}

/// 本文件钉的是 F2 ① 本身（快照、钩子事件、reflog）。冲突后的两端判定（`svn_follow_two_end.rs`）也能
/// 接住其中不少形状：F2 ① 坏了、改成冲突后由两端判定跟完，结果看着一样。所以这里要求两端判定没出手
/// （独立 review）；要它出手的用例用 [`done_any`]。
fn done(fx: &SvnFixture) -> FollowReport {
    let rep = done_any(fx);
    assert!(
        rep.two_end.is_empty(),
        "应当由 F2 ① 处理，不该走到两端判定：{:?}",
        rep.two_end
    );
    rep
}

fn done_any(fx: &SvnFixture) -> FollowReport {
    match follow(&fx.wc_str(), "op1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message)) {
        FollowOutcome::Done { report } => *report,
        other => panic!("应当 Done：{other:?}"),
    }
}

fn inbox_count(fx: &SvnFixture) -> usize {
    std::fs::read_dir(inbox_dir(&fx.wc_str()))
        .map(|d| d.count())
        .unwrap_or(0)
}

/// 暂存了中间版 a-mid，磁盘是最终版 a-final；快照（时刻 1000）在暂存之后、提交之前。
fn staged_intermediate(fx: &SvnFixture) {
    write(fx, A, "a-mid\n");
    git(fx, &["add", A]);
    write(fx, A, "a-final\n");
    mark_at(fx, 1_000);
}

#[test]
fn with_hooks_stage_older_than_mark_is_discarded_for_my_commit_event() {
    let fx = hybrid_with_colleague();
    // 旧规则下作者不是我：会走三方合并、丢失暂存。丢弃只能来自事件
    set_me(&fx, "somebody-else");
    staged_intermediate(&fx);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.evidence, Evidence::Hooks);
    assert_eq!(rep.stage.discarded, vec![A.to_string()]);
    assert!(rep.stage.uncertain.is_empty());
    assert!(git(&fx, &["status", "--porcelain"]).is_empty());
}

#[test]
fn with_hooks_stage_differing_from_mark_is_kept_uncertain() {
    let fx = hybrid_with_colleague();
    i_am_the_committer(&fx);
    // 快照里没有这份暂存：暂存可能是提交之后才做的
    mark_at(&fx, 1_000);
    write(&fx, A, "a-final\n");
    hook_commit(&fx, A, 2_000, 2_100);
    write(&fx, A, "a-after\n");
    git(&fx, &["add", A]);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.stage.uncertain, vec![A.to_string()]);
    assert_eq!(staged_blob(&fx, A), "a-after");
}

#[test]
fn with_hooks_mark_not_before_t_commit_is_uncertain() {
    let fx = hybrid_with_colleague();
    // 旧规则会丢弃（作者是我、暂存在快照里）；事件说快照不早于提交，拿不准
    i_am_the_committer(&fx);
    staged_intermediate(&fx);
    mark_at(&fx, 3_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.stage.uncertain, vec![A.to_string()]);
    assert!(rep.stage.discarded.is_empty());
    assert_eq!(staged_blob(&fx, A), "a-mid");
}

#[test]
fn with_hooks_post_without_pre_is_uncertain() {
    let fx = hybrid_with_colleague();
    i_am_the_committer(&fx);
    staged_intermediate(&fx);
    let r = tortoise_commit(&fx, A);
    event(&fx, "post_commit", 2_100, &[A], Some(r));
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.stage.uncertain, vec![A.to_string()]);
    assert!(rep.stage.discarded.is_empty());
}

#[test]
fn with_hooks_my_author_without_event_is_uncertain_not_discarded() {
    // 分析 R22：另一台机器、命令行 svn 的提交没有本机事件。旧规则按作者丢弃，钩子健康时不丢
    let fx = hybrid_with_colleague();
    i_am_the_committer(&fx);
    staged_intermediate(&fx);
    tortoise_commit(&fx, A);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.evidence, Evidence::Hooks);
    assert_eq!(rep.stage.uncertain, vec![A.to_string()]);
    assert!(rep.stage.discarded.is_empty());
}

/// 同事改了 A 的最后一行，我暂存了第一行；作者在 file:// 下与我相同。
/// 返回同事的 revision。
fn colleague_change_with_my_stage(fx: &SvnFixture) -> u64 {
    i_am_the_committer(fx);
    write(fx, A, "1\n2\n3\n4\n5\n6\n7\n8\n");
    tortoise_commit(fx, A);
    let _h = healthy();
    done(fx);
    drop(_h);
    fx.colleague_commits(A, "1\n2\n3\n4\n5\n6\n7\ncolleague\n");
    let r = youngest(fx);
    write(fx, A, "mine\n2\n3\n4\n5\n6\n7\n8\n");
    git(fx, &["add", A]);
    svn_update(fx, A);
    r
}

#[test]
fn with_hooks_update_event_path_is_three_way_merged() {
    // 旧规则：作者是我、没有快照 → 拿不准、原样保留。更新事件说变化来自服务器 → 三方合并
    let fx = hybrid_with_colleague();
    let r = colleague_change_with_my_stage(&fx);
    event(&fx, "post_update", 9_000, &[A], Some(r));
    let _h = healthy();

    let rep = done(&fx);

    assert!(
        matches!(rep.stage.decisions.get(A), Some(StageDecision::Merged(_))),
        "{:?}",
        rep.stage
    );
    assert_eq!(staged_blob(&fx, A), "mine\n2\n3\n4\n5\n6\n7\ncolleague");
}

#[test]
fn with_hooks_later_update_beats_earlier_commit_and_tie_goes_to_commit() {
    // 更新的 revision 更高：按更新（三方合并）
    let fx = hybrid_with_colleague();
    let r = colleague_change_with_my_stage(&fx);
    event(&fx, "pre_commit", 8_000, &[A], None);
    event(&fx, "post_commit", 8_100, &[A], Some(r - 1));
    event(&fx, "post_update", 9_000, &[A], Some(r));
    let _h = healthy();
    let rep = done(&fx);
    assert!(
        matches!(rep.stage.decisions.get(A), Some(StageDecision::Merged(_))),
        "{:?}",
        rep.stage
    );
    drop(_h);

    // revision 相同：按提交。快照（1000）早于 t_commit（2000），暂存也在快照里 → 中间版本，丢弃。
    // 按更新的话会是三方合并，两种结论能分开
    let fx = hybrid_with_colleague();
    let r = colleague_change_with_my_stage(&fx);
    mark_at(&fx, 1_000);
    event(&fx, "pre_commit", 2_000, &[A], None);
    event(&fx, "post_commit", 2_100, &[A], Some(r));
    event(&fx, "post_update", 9_000, &[A], Some(r));
    let _h = healthy();
    let rep = done(&fx);
    assert_eq!(rep.stage.discarded, vec![A.to_string()], "{:?}", rep.stage);
}

/// 把 `rel` 铺成 8 行并收进基线：后面的用例要让 commit 与 SVN 改不同的行，重放才不冲突，
/// 「换成 SVN 版本」和「照常重放」的结果才分得开。
fn seed_lines(fx: &SvnFixture, rel: &str) {
    write(fx, rel, "1\n2\n3\n4\n5\n6\n7\n8\n");
    tortoise_commit(fx, rel);
    let _h = healthy();
    done(fx);
}

#[test]
fn with_hooks_my_author_without_event_commit_path_is_replayed_not_superseded() {
    // 分析 R22 的 commit 版本：B 的 SVN 提交作者是我，却没有本机事件。旧规则按作者把 commit 里的
    // B 换成 SVN 版本，「mine」一行就丢了。钩子健康时只认事件，B 照常重放
    let fx = hybrid_with_colleague();
    i_am_the_committer(&fx);
    seed_lines(&fx, B);
    write(&fx, A, "a2\n");
    write(&fx, B, "mine\n2\n3\n4\n5\n6\n7\n8\n");
    let c = commit_all(&fx, "中间版本");
    write(&fx, A, "a3\n");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    fx.colleague_commits(B, "1\n2\n3\n4\n5\n6\n7\nsvn\n");
    svn_update(&fx, B);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.rewritten, vec![(c, vec![A.to_string()])]);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "a3");
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "mine\n2\n3\n4\n5\n6\n7\nsvn");
}

#[test]
fn with_hooks_commit_made_after_the_svn_commit_keeps_its_work() {
    // 快照晚于这次 TortoiseSVN 提交：快照里的 commit 不一定早于提交，可能是提交之后的新工作。
    // 换成 SVN 版本会把「mine」一行静默丢掉，所以照常重放
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    hook_commit(&fx, A, 2_000, 2_100);
    write(&fx, A, "mine\n2\n3\n4\n5\n6\n7\nfinal\n");
    commit_all(&fx, "提交之后的新工作");
    mark_at(&fx, 3_000);
    let _h = healthy();

    let rep = done(&fx);

    assert!(rep.rewritten.is_empty(), "{:?}", rep.rewritten);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "mine\n2\n3\n4\n5\n6\n7\nfinal");
}

#[test]
fn with_hooks_intermediate_commit_is_superseded_for_an_event_path() {
    // U3：git 里提交过中间版本，TortoiseSVN 提交了最终版。旧规则作者不是我 → 不替换、冲突
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    write(&fx, A, "a2\n");
    write(&fx, B, "b2\n");
    let c = commit_all(&fx, "中间版本");
    write(&fx, A, "a3\n");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.rewritten, vec![(c, vec![A.to_string()])]);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "a3");
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b2");
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[test]
fn a_tortoise_commit_right_after_a_follow_still_supersedes_the_intermediate_commit() {
    // 2026-11-26 使用报告第 2.4 节：跟进收尾清掉了快照，之后直接去 TortoiseSVN 提交、没切回 jkk，
    // 失焦快照一直没有，F2 ① 静默失效，commit 里的中间版本在重放时冲突
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    write(&fx, A, "a2\n");
    write(&fx, B, "b2\n");
    commit_all(&fx, "中间版本");
    fx.colleague_commits("Code/C.cs", "c1\n");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = healthy();
    done(&fx);
    let c = oid(&fx, "HEAD");
    write(&fx, A, "a3\n");
    let t = now_ms();
    hook_commit(&fx, A, t + 1_000, t + 1_100);

    let rep = done(&fx);

    assert_eq!(rep.rewritten, vec![(c, vec![A.to_string()])]);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "a3");
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b2");
}

#[test]
fn with_hooks_work_committed_after_a_held_back_tortoise_commit_is_not_superseded() {
    // 与 `svn_follow_auto.rs` 的同名用例同形：A 的那次提交早于收尾快照，留在旧基线上。有钩子时按
    // 提交开始时刻比，它不算快照之后，之后才提交的 a4 不会被换掉
    let fx = hybrid_with_colleague();
    write(&fx, A, "a3\n");
    let t = now_ms();
    hook_commit(&fx, A, t, t + 100);
    write(&fx, A, "a4\n");
    commit_all(&fx, "提交之后的新工作");
    fx.colleague_commits(B, "b2\n");
    svn_update(&fx, B);
    let _h = healthy();
    match follow_auto(&fx.wc_str(), "auto1").unwrap() {
        AutoFollowOutcome::Done { report } => {
            let held: Vec<&str> = report.held_back.iter().map(|h| h.path.as_str()).collect();
            assert_eq!(held, vec![A]);
        }
        other => panic!("应当部分跟进：{other:?}"),
    }

    match follow(&fx.wc_str(), "op2").unwrap() {
        FollowOutcome::NeedsManual { files, .. } => assert_eq!(files, vec![A.to_string()]),
        other => panic!("应当 NeedsManual，a4 不能被换掉：{other:?}"),
    }
}

#[test]
fn a_partial_tortoise_commit_keeps_the_uncommitted_part_of_the_commit() {
    // 「部分提交」事故：commit 改了第 1、8 行，TortoiseSVN 只提交了第 8 行（第 1 行临时撤出工作副本）。
    // 整个换成 SVN 版本会把第 1 行从 work 分支上静默去掉。三方合并干净、结果不等于 SVN 版本：不换
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "mine\n2\n3\n4\n5\n6\n7\nfinal\n");
    let c = commit_all(&fx, "改了两处");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    write(&fx, A, "mine\n2\n3\n4\n5\n6\n7\nfinal\n");
    let _h = healthy();

    let rep = done(&fx);

    assert!(rep.rewritten.is_empty(), "{:?}", rep.rewritten);
    assert_eq!(rep.not_rewritten, vec![(c, vec![A.to_string()])]);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "mine\n2\n3\n4\n5\n6\n7\nfinal");
}

#[test]
fn a_partial_tortoise_commit_with_a_conflict_elsewhere_is_not_superseded() {
    // 同上，但提交的那一处在 SVN 里又改成了别的（第 8 行 x → final）：合并有冲突，冲突块以外的第 1 行
    // 在 SVN 版本里没有。不换，照常重放，冲突交给冲突框
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "mine\n2\n3\n4\n5\n6\n7\nx\n");
    commit_all(&fx, "改了两处");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    match follow(&fx.wc_str(), "op1").unwrap() {
        FollowOutcome::NeedsManual { files, .. } => assert_eq!(files, vec![A.to_string()]),
        other => panic!("应当 NeedsManual：{other:?}"),
    }
}

#[test]
fn two_commits_on_a_file_merged_and_committed_whole_in_tortoise_are_both_superseded() {
    // 现场的两个 .cs：两个本地提交各改一处，同事也改了这个文件，TortoiseSVN update 合好后整个提交
    // （r40188）。每个提交的改动都在 SVN 版本里，两个都换，变空后丢掉
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "d1\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "第一处");
    write(&fx, A, "d1\n2\n3\nd2\n5\n6\n7\n8\n");
    commit_all(&fx, "第二处");
    fx.colleague_commits("Code/C.cs", "c1\n");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = healthy();
    done(&fx);
    fx.colleague_commits(A, "1\n2\n3\n4\n5\n6\n7\nsvn\n");
    svn_update(&fx, A);
    let t = now_ms();
    hook_commit(&fx, A, t + 1_000, t + 1_100);

    let rep = done(&fx);

    assert_eq!(rep.dropped.len(), 2, "{:?}", rep.dropped);
    assert_eq!(oid(&fx, "HEAD"), oid(&fx, "svn/base"));
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "d1\n2\n3\nd2\n5\n6\n7\nsvn");
}

#[test]
fn a_later_commit_is_not_superseded_on_a_path_an_earlier_commit_kept() {
    // 独立 review 第 1 条：C1 加了调试行 B，C2 删掉 B、加了 D，TortoiseSVN 提交的是只有 D 的最终版。
    // C1 单独看不通过（B 不在 SVN 上），照常重放；C2 单独看等于 SVN 版本，换掉的话它删 B 的改动就没了，
    // 分支上又出现 B。前面的 commit 没通过的路径，后面的也不换
    //
    // 之后还有 C3 接着改了它：分支顶端与 SVN 不同，不走整条换（2026-12-09 决策日志 T3），仍逐个核对
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\nB\n3\n4\n5\n6\n7\n8\n");
    let c1 = commit_all(&fx, "加调试行");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nD\n");
    let c2 = commit_all(&fx, "删调试行、加 D");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nD\nE\n");
    commit_all(&fx, "提交之后接着改");
    let _h = healthy();

    let rep = done(&fx);

    assert!(rep.rewritten.is_empty(), "{:?}", rep.rewritten);
    assert_eq!(
        rep.not_rewritten,
        vec![(c1, vec![A.to_string()]), (c2, vec![A.to_string()])]
    );
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "1\n2\n3\n4\n5\n6\n7\nD\nE");
}

#[test]
fn a_debug_line_does_not_come_back_when_the_tip_equals_svn() {
    // 同上，没有 C3：分支顶端就是 SVN 版本，C1、C2 整条换掉，B 不会回来，两个提交变空丢掉
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\nB\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "加调试行");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nD\n");
    commit_all(&fx, "删调试行、加 D");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let rep = done(&fx);

    assert!(rep.not_rewritten.is_empty(), "{:?}", rep.not_rewritten);
    assert_eq!(rep.dropped.len(), 2, "{:?}", rep.dropped);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "1\n2\n3\n4\n5\n6\n7\nD");
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b-local");
}

#[test]
fn a_large_binary_committed_whole_in_tortoise_is_still_superseded() {
    // 独立 review 第 2 条：超过 8 MB 的二进制（贴图、模型）只能整个提交，照旧换成 SVN 版本
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    let big = "Code/Big.cs";
    let blob = |tag: u8| {
        let mut v = vec![0u8; 9 << 20];
        v[0] = tag;
        v
    };
    std::fs::write(fx.wc().join(big), blob(1)).unwrap();
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", big]);
    tortoise_commit(&fx, big);
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = healthy();
    done(&fx);
    std::fs::write(fx.wc().join(big), blob(2)).unwrap();
    let c = commit_all(&fx, "中间版本");
    std::fs::write(fx.wc().join(big), blob(3)).unwrap();
    mark_at(&fx, 1_000);
    hook_commit(&fx, big, 2_000, 2_100);

    let rep = done(&fx);

    assert_eq!(rep.rewritten, vec![(c, vec![big.to_string()])]);
    assert!(rep.not_rewritten.is_empty(), "{:?}", rep.not_rewritten);
}

#[test]
fn the_check_falls_back_to_git_when_in_process_reads_are_refused() {
    // 独立 review 第 3 条：有 replace ref 时进程内读一律交回 git 命令。核对也要退回 ls-tree，
    // 不能因此把 F2 ① 整个关掉
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    let tree = git(&fx, &["write-tree"]);
    let x = git(&fx, &["commit-tree", &tree, "-m", "x"]);
    let y = git(&fx, &["commit-tree", &tree, "-m", "y"]);
    git(&fx, &["replace", &x, &y]);
    write(&fx, A, "a2\n");
    let c = commit_all(&fx, "中间版本");
    write(&fx, A, "a3\n");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.rewritten, vec![(c, vec![A.to_string()])]);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "a3");
}

#[test]
fn a_utf16_text_file_is_not_superseded_without_a_line_check() {
    // 独立 review 第 5 条：UTF-16 文本按字节有 NUL，按二进制放行的话，只提交了一部分时没提交的那部分
    // 照样被换掉。带 BOM 的按「核对不了」处理，不换
    let fx = hybrid_with_colleague();
    let wide = "Code/Strings.cs";
    let utf16 = |s: &str| {
        let mut v = vec![0xFF, 0xFE];
        v.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        v
    };
    std::fs::write(fx.wc().join(wide), utf16("1\n2\n3\n4\n5\n6\n7\n8\n")).unwrap();
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", wide]);
    tortoise_commit(&fx, wide);
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = healthy();
    done(&fx);
    std::fs::write(fx.wc().join(wide), utf16("mine\n2\n3\n4\n5\n6\n7\nfinal\n")).unwrap();
    let c = commit_all(&fx, "改了两处");
    std::fs::write(fx.wc().join(wide), utf16("1\n2\n3\n4\n5\n6\n7\nfinal\n")).unwrap();
    mark_at(&fx, 1_000);
    hook_commit(&fx, wide, 2_000, 2_100);

    // 不换就照常重放：git 把它当二进制，两边都改了，冲突交给冲突框
    match follow(&fx.wc_str(), "op1").unwrap() {
        FollowOutcome::NeedsManual { at, files, .. } => {
            assert_eq!(at, c);
            assert_eq!(files, vec![wide.to_string()]);
        }
        other => panic!("应当 NeedsManual，不能整个换成 SVN 版本：{other:?}"),
    }
}

#[test]
fn a_line_moved_before_the_tortoise_commit_is_no_longer_superseded() {
    // W14：commit 在第 2 行后加了 foo，TortoiseSVN 提交前挪到了第 6 行后。三方合并干净、结果里 foo 有
    // 两份，与 SVN 版本不同：和「只提交了一部分」分不开，按会丢改动处理，不换（计划 Task 2 的取舍）。
    // 退回 F2 ① 之前的处理：重放结果与磁盘对不上，跟进报告列出来（条件 11 拦自动跟进）
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\nfoo\n3\n4\n5\n6\n7\n8\n");
    let c = commit_all(&fx, "加 foo");
    write(&fx, A, "1\n2\n3\n4\n5\n6\nfoo\n7\n8\n");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let rep = done(&fx);

    assert!(rep.rewritten.is_empty(), "{:?}", rep.rewritten);
    // 独立 review 第 4 条：报告里说明为什么没换，用户看到 drift 时知道原因
    assert_eq!(rep.not_rewritten, vec![(c, vec![A.to_string()])]);
    assert_eq!(rep.drift, vec![A.to_string()]);
    assert_eq!(rep.overlap.len(), 1);
    assert!(!rep.overlap[0].matches_disk);
    assert_eq!(
        show(&fx, "HEAD:Code/A.cs"),
        "1\n2\nfoo\n3\n4\n5\n6\nfoo\n7\n8"
    );
}

// ---- F2 ① 按 reflog 认「早于这次 SVN 提交」（2026-11-30 使用报告方案 A） ----
//
// 现场：两个本地提交（中间版、最终版）只改了一个文件，TortoiseSVN 把最终版一次提交上去。当天一直
// 没写失焦快照，F2 ① 认不出这两个提交早于那次提交，中间版重放时与 SVN 的最终版冲突，自动跟进整次
// 放弃；之后的快照都晚于那次提交，以后每次都卡在同一处。
//
// reflog 的时刻只到秒：提交框点确定的时刻取「现在 + 1 秒」，前面的提交就确定早于它。

/// 两个本地提交：第 8 行先改成中间版 mid，再改成最终版（第 1、8 行 final）。
fn intermediate_then_final(fx: &SvnFixture) -> (String, String) {
    seed_lines(fx, A);
    write(fx, A, "1\n2\n3\n4\n5\n6\n7\nmid\n");
    let c1 = commit_all(fx, "中间版本");
    write(fx, A, "final\n2\n3\n4\n5\n6\n7\nfinal\n");
    let c2 = commit_all(fx, "最终版");
    (c1, c2)
}

/// 在固定时刻（unix 秒）提交：reflog 记的是提交者时间。
fn commit_all_at(fx: &SvnFixture, msg: &str, secs: i64) -> String {
    git(fx, &["add", "-A"]);
    let date = format!("@{secs} +0000");
    let out = Command::new("git")
        .current_dir(fx.wc())
        .env("GIT_COMMITTER_DATE", &date)
        .env("GIT_AUTHOR_DATE", &date)
        .args(["commit", "-qm", msg])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    oid(fx, "HEAD")
}

#[test]
fn two_commits_squashed_into_one_tortoise_commit_are_superseded_without_a_usable_mark() {
    // 现场 11-28 / 11-30：唯一的快照是上一次跟进收尾写的，早于两个提交；同事随后在同一文件别处
    // 改了一行（r40208）。两个提交都在 SVN 提交开始那一刻的 HEAD 里，都换成 SVN 版本，变空丢掉
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    intermediate_then_final(&fx);
    let t = now_ms() + 1_000;
    hook_commit(&fx, A, t, t + 100);
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = healthy();

    match follow_auto(&fx.wc_str(), "auto1").unwrap() {
        AutoFollowOutcome::Done { report } => {
            assert_eq!(report.dropped.len(), 2, "{:?}", report.dropped);
        }
        other => panic!("应当自动跟进完成：{other:?}"),
    }
    assert_eq!(oid(&fx, "HEAD"), oid(&fx, "svn/base"));
    assert_eq!(
        show(&fx, "HEAD:Code/A.cs"),
        "final\n2\n3\nsvn\n5\n6\n7\nfinal"
    );
}

#[test]
fn a_mark_written_after_the_tortoise_commit_does_not_hide_the_earlier_commits() {
    // 「错过一次就一直卡住」：11-28 15:21 之后的快照都晚于 r40198，按快照判那次提交不算「快照之后」。
    // reflog 不看快照，照样认得出
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    intermediate_then_final(&fx);
    let t = now_ms() + 1_000;
    hook_commit(&fx, A, t, t + 100);
    mark_at(&fx, t + 5_000);
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.dropped.len(), 2, "{:?}", rep.dropped);
    assert_eq!(oid(&fx, "HEAD"), oid(&fx, "svn/base"));
}

#[test]
fn a_branch_left_behind_by_the_earlier_conflict_is_followed_once_the_commits_are_recognised() {
    // 现场 11-30：11-28 15:20 那次跟进冲突、只发布了基线（基线已含 r40198），work 从此落后；
    // 之后同事又改了同一文件。分支落后时 F2 ① 按分支自己的基线算，两个提交照样认得出
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    intermediate_then_final(&fx);
    // 分支上还有别的本地工作（现场还有 25 个）：分支顶端与 SVN 不一样，不会整条直接落到基线上
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    let t = now_ms() + 1_000;
    hook_commit(&fx, A, t, t + 100);
    {
        // 钩子没注册时认不出，冲突，只发布基线；事件留在收件箱里。现在的版本冲突后还会做两端判定、
        // 直接跟进完（`svn_follow_two_end.rs`），这里关掉它，造出旧版本留下的现场
        let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
        let _old = fault::without_two_end();
        match follow(&fx.wc_str(), "op1").unwrap() {
            FollowOutcome::NeedsManual {
                baseline_published, ..
            } => assert!(baseline_published),
            other => panic!("应当冲突：{other:?}"),
        }
    }
    assert_ne!(
        git(&fx, &["merge-base", "HEAD", "svn/base"]),
        oid(&fx, "svn/base"),
        "work 应当落后基线"
    );
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.dropped.len(), 2, "{:?}", rep.dropped);
    assert_eq!(
        git(&fx, &["merge-base", "HEAD", "svn/base"]),
        oid(&fx, "svn/base")
    );
    assert_eq!(
        show(&fx, "HEAD:Code/A.cs"),
        "final\n2\n3\nsvn\n5\n6\n7\nfinal"
    );
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b-local");
}

#[test]
fn a_tortoise_commit_not_yet_in_the_new_baseline_is_not_used_by_reflog() {
    // 独立 review：路径因为别的改动进了这次跟进，我的提交却不在新基线里（工作副本里这个文件还停在
    // 更早的 revision）。换成新基线的版本会丢掉提交之前的改动，不认。事件的 revision 比工作副本里
    // 这个文件的最后修改 revision 新，就是这个形状
    //
    // reflog 不认，照常重放、冲突。之后两端判定按内容认出分支的净改动都在 SVN 上，跟进完成：
    // `two_end` 有它，就说明 F2 ① 没在重放之前换掉它（换了就不会冲突，走不到两端判定）
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    intermediate_then_final(&fx);
    let committed = tortoise_commit(&fx, A);
    let t = now_ms() + 1_000;
    event(&fx, "pre_commit", t, &[A], None);
    event(&fx, "post_commit", t + 100, &[A], Some(committed + 50));
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = healthy();

    let rep = done_any(&fx);

    assert_eq!(rep.two_end, vec![A.to_string()]);
    assert!(rep.not_rewritten.is_empty(), "{:?}", rep.not_rewritten);
}

#[test]
fn the_auto_conflict_names_my_own_tortoise_commit_on_the_file() {
    // 现场横幅只写了「r40208 heidi」，冲突来自自己的 r40198。Post 没配上 Pre（提交开始时刻不知道）
    // 时 reflog 帮不上，照样冲突，但横幅要点出自己的那次提交
    //
    // 同事改的是紧挨着我第 1 行的第 2 行：两端判定的位置守卫不放行，冲突留着（改在不挨着的地方时，
    // 两端判定会直接跟进完，见 `svn_follow_two_end.rs`）
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    intermediate_then_final(&fx);
    let mine = tortoise_commit(&fx, A);
    event(&fx, "post_commit", now_ms(), &[A], Some(mine));
    fx.colleague_commits(A, "final\nsvn\n3\n4\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = healthy();

    match follow_auto(&fx.wc_str(), "auto1").unwrap() {
        AutoFollowOutcome::Skipped {
            conflict: Some(c),
            message,
            ..
        } => {
            // 托盘那句也要点出来（独立 review）
            assert!(
                message.contains(&format!("你自己在 r{mine} 也提交过它")),
                "{message}"
            );
            assert_eq!(c.files.len(), 1);
            assert_eq!(c.files[0].mine_rev, Some(mine));
            assert_ne!(c.files[0].rev, Some(mine), "最后改它的是同事");
        }
        other => panic!("应当被冲突拦下：{other:?}"),
    }
}

#[test]
fn work_committed_after_the_tortoise_commit_is_not_superseded_by_reflog() {
    // SVN 提交之后才有的提交不在那一刻的 HEAD 里：它的改动（第 1 行 mine）不在 SVN 上，照常重放
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nmid\n");
    write(&fx, B, "b2\n");
    let c1 = commit_all(&fx, "中间版本，顺带改了 B");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    let t = now_ms() + 1_000;
    hook_commit(&fx, A, t, t + 100);
    write(&fx, A, "mine\n2\n3\n4\n5\n6\n7\nfinal\n");
    commit_all_at(&fx, "提交之后的新工作", t / 1_000 + 2);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.rewritten, vec![(c1, vec![A.to_string()])]);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "mine\n2\n3\n4\n5\n6\n7\nfinal");
}

#[test]
fn stale_hooks_fall_back_to_heuristic() {
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    staged_intermediate(&fx);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = fault::pretend_hook_health(HookHealth::Stale {
        reasons: vec!["exe 换了位置".into()],
    });

    let rep = done(&fx);

    assert_eq!(rep.evidence, Evidence::Heuristic);
    assert!(rep.stage.discarded.is_empty(), "失效时不能按事件丢弃");
}

#[test]
fn not_registered_reports_heuristic_and_keeps_inbox() {
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    staged_intermediate(&fx);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);

    let rep = done(&fx);

    assert_eq!(rep.evidence, Evidence::Heuristic);
    assert_eq!(inbox_count(&fx), 2, "没用上的事件不清理");
}

#[test]
fn follow_prunes_processed_events() {
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    staged_intermediate(&fx);
    hook_commit(&fx, A, 2_000, 2_100);
    // 跟进开始之后才到的事件（时刻在很远的将来）：留着给下一次
    event(&fx, "post_update", i64::MAX / 2, &[B], Some(99));
    let _h = healthy();

    done(&fx);

    assert_eq!(inbox_count(&fx), 1);
}

// ---- 提交框里看过警告的泄漏（设计 2026-11-16-tsvn-acknowledged-leaks） ----
//
// Check-commit 用真的钩子入口跑（`run_hook`），磁盘上是什么它就警告什么；Pre / Post 照旧手写。

const L_MSG: &str = "本地补丁\n\nLocal-Only: true";

/// 真跑一次 Check-commit：PATH 是 `rels`，时刻 `at_ms`。返回退出码（1 = 拦下、弹了警告）。
fn hook_check(fx: &SvnFixture, rels: &[&str], at_ms: i64) -> i32 {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = fx.wc_str().replace('\\', "/");
    let body: String = rels.iter().map(|r| format!("{root}/{r}\r\n")).collect();
    let p = tmp.path().join("p.tmp");
    std::fs::write(&p, body).unwrap();
    let m = tmp.path().join("m.tmp");
    std::fs::write(&m, "").unwrap();
    let args: Vec<std::ffi::OsString> = [
        "--tsvn-hook".to_string(),
        "check_commit".into(),
        "--repo".into(),
        fx.wc_str(),
        p.display().to_string(),
        m.display().to_string(),
        fx.wc_str(),
    ]
    .iter()
    .map(Into::into)
    .collect();
    run_hook(&parse_hook_args(&args).unwrap(), at_ms).code
}

/// 被警告后点 Proceed anyway：Check-commit 拦下（弹框）→ Pre → 真提交 → Post。
fn proceed_anyway(fx: &SvnFixture, rel: &str, at_ms: i64) -> u64 {
    assert_eq!(
        hook_check(fx, &[rel], at_ms),
        1,
        "Check-commit 应当弹出警告"
    );
    hook_commit(fx, rel, at_ms + 100, at_ms + 200)
}

/// 分支上一个 Local-Only commit，把 A 改成补丁版本。返回它的 OID。
fn local_only_on_a(fx: &SvnFixture) -> String {
    write(fx, A, "a-log\n");
    commit_all(fx, L_MSG)
}

fn auto(fx: &SvnFixture) -> AutoFollowOutcome {
    follow_auto(&fx.wc_str(), "auto1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}
fn auto_done(fx: &SvnFixture) -> FollowReport {
    match auto(fx) {
        AutoFollowOutcome::Done { report } => *report,
        other => panic!("应当自动跟进完成：{other:?}"),
    }
}
fn auto_skipped(fx: &SvnFixture) -> String {
    match auto(fx) {
        AutoFollowOutcome::Skipped { code, message, .. } => {
            assert_eq!(code, "svn_auto_follow_leak", "{message}");
            message
        }
        other => panic!("应当因泄漏不自动跟进：{other:?}"),
    }
}
fn leak_paths(leaks: &[Leak]) -> Vec<String> {
    leaks.iter().map(|l| l.path.clone()).collect()
}

#[test]
fn proceed_anyway_leak_does_not_stop_auto_follow() {
    let fx = hybrid_with_colleague();
    let l = local_only_on_a(&fx);
    // 用真实时刻：1970 年的事件会被 14 天 TTL 清掉，测不出 C / P / Q 是跟着处理过的 Post 一起删的
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    proceed_anyway(&fx, A, now - 60_000);
    // 跟进开始之后才到的事件（时刻在很远的将来）：留着给下一次，证明清理不是一刀切
    event(&fx, "post_update", i64::MAX / 2, &[B], Some(99));
    let _h = healthy();

    let rep = auto_done(&fx);

    assert!(rep.leaks.is_empty(), "{:?}", rep.leaks);
    assert_eq!(leak_paths(&rep.acknowledged_leaks), vec![A.to_string()]);
    assert_eq!(rep.acknowledged_leaks[0].commit, l);
    assert!(
        rep.held_back.is_empty(),
        "不留在旧基线：{:?}",
        rep.held_back
    );
    assert_eq!(show(&fx, "svn/base:Code/A.cs"), "a-log");
    assert_eq!(rep.dropped, vec![l], "补丁整个上了 SVN，重放后变空、丢弃");
    assert_eq!(
        inbox_count(&fx),
        1,
        "用过的 C / P / Q 一起清掉，将来的那条留着"
    );
}

#[test]
fn a_clean_recheck_after_an_abort_is_the_one_that_counts() {
    // Abort → 提交后恢复删掉补丁 → 再提交：第二次 Check-commit 是干净的。即使补丁另从别处上了服务器，
    // 配上的也是干净的那次，不算确认（设计 §5.2 表第 3 行）
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    assert_eq!(hook_check(&fx, &[A], 1_000), 1);
    write_event(
        &fx.wc_str(),
        &TsvnEvent {
            version: 1,
            kind: "check_commit".into(),
            at_ms: 1_050,
            paths: vec![A.to_string()],
            revision: None,
            error: None,
            warned: Some(Vec::new()),
            cleared: None,
        },
    )
    .unwrap();
    hook_commit(&fx, A, 1_100, 1_200);
    let _h = healthy();

    auto_skipped(&fx);
}

#[test]
fn proceed_anyway_leak_is_reported_apart_in_a_manual_follow() {
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    proceed_anyway(&fx, A, 1_000);
    let _h = healthy();

    let rep = done(&fx);

    assert!(rep.leaks.is_empty(), "{:?}", rep.leaks);
    assert_eq!(leak_paths(&rep.acknowledged_leaks), vec![A.to_string()]);
}

#[test]
fn warned_then_committed_from_the_command_line_still_stops_auto_follow() {
    // Abort 之后用命令行 svn ci：只有 C，没有 P / Q
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    assert_eq!(hook_check(&fx, &[A], 1_000), 1);
    tortoise_commit(&fx, A);
    let _h = healthy();

    auto_skipped(&fx);
    let rep = done(&fx);
    assert_eq!(leak_paths(&rep.leaks), vec![A.to_string()]);
    assert!(rep.acknowledged_leaks.is_empty());
}

#[test]
fn a_tortoise_commit_without_a_check_still_stops_auto_follow() {
    // 关掉了「提交前拦截本地补丁」，或 Check-commit 算不出：P → Q，没有 C
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    hook_commit(&fx, A, 1_100, 1_200);
    let _h = healthy();

    auto_skipped(&fx);
}

#[test]
fn acknowledgement_is_not_used_when_hooks_are_not_healthy() {
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    proceed_anyway(&fx, A, 1_000);
    let _h = fault::pretend_hook_health(HookHealth::Stale {
        reasons: vec!["exe 换了位置".into()],
    });

    auto_skipped(&fx);
}

#[test]
fn a_local_only_commit_rewritten_after_the_warning_still_stops_auto_follow() {
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    assert_eq!(hook_check(&fx, &[A], 1_000), 1);
    // 警告之后、提交之前重写了这个 commit：OID 变了，对不上
    git(
        &fx,
        &[
            "commit",
            "--amend",
            "-qm",
            "本地补丁（改过说明）\n\nLocal-Only: true",
        ],
    );
    hook_commit(&fx, A, 1_100, 1_200);
    let _h = healthy();

    auto_skipped(&fx);
}

#[test]
fn only_the_unacknowledged_file_stays_behind() {
    // 补丁改了 A 和 B：A 是在提交框里看过警告后提交的，B 是命令行提交的
    let fx = hybrid_with_colleague();
    write(&fx, A, "a-log\n");
    write(&fx, B, "b-log\n");
    commit_all(&fx, L_MSG);
    proceed_anyway(&fx, A, 1_000);
    tortoise_commit(&fx, B);
    let _h = healthy();

    let rep = auto_done(&fx);

    // 部分跟进的报告是第二遍（排除留下的文件之后）算的，B 的泄漏只出现在留下的原因里
    assert_eq!(leak_paths(&rep.acknowledged_leaks), vec![A.to_string()]);
    let held: Vec<String> = rep.held_back.iter().map(|h| h.path.clone()).collect();
    assert_eq!(held, vec![B.to_string()]);
    assert!(
        rep.held_back[0].reason.contains("Local-Only"),
        "{:?}",
        rep.held_back
    );
    assert_eq!(show(&fx, "svn/base:Code/A.cs"), "a-log");
    assert_eq!(show(&fx, "svn/base:Code/B.cs"), "b1");
}

#[test]
fn an_unwarned_hunk_in_the_same_file_still_stops_auto_follow() {
    // 同一个文件两处补丁，C 里只警告过第 2 行那一处（手写 C，模拟警告之后又改了磁盘）
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2-log\n3\n4\n5\n6\n7-log\n8\n");
    let l = commit_all(&fx, L_MSG);
    write_event(
        &fx.wc_str(),
        &TsvnEvent {
            version: 1,
            kind: "check_commit".into(),
            at_ms: 1_000,
            paths: vec![A.to_string()],
            revision: None,
            error: None,
            warned: Some(vec![WarnedHunk {
                commit: l.clone(),
                path: A.to_string(),
                old_start: 2,
                lines: 1,
            }]),
            cleared: None,
        },
    )
    .unwrap();
    hook_commit(&fx, A, 1_100, 1_200);
    let _h = healthy();

    let message = auto_skipped(&fx);
    assert!(message.contains(A), "{message}");
    let rep = done(&fx);
    let starts = |leaks: &[Leak]| -> Vec<u32> {
        leaks
            .iter()
            .flat_map(|l| l.hunks.iter().map(|h| h.old_start))
            .collect()
    };
    assert_eq!(starts(&rep.leaks), vec![7]);
    assert_eq!(starts(&rep.acknowledged_leaks), vec![2]);
}

#[test]
fn a_sibling_branch_with_the_same_commit_stays_behind_without_stopping_auto_follow() {
    // 另一条分支带着同一个 Local-Only commit（同一个 OID）：它照旧不移动（本期不处理落后基线），
    // 但它的泄漏同样是看过警告的，不该挡住当前分支的自动跟进
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    git(&fx, &["branch", "sib"]);
    proceed_anyway(&fx, A, 1_000);
    let _h = healthy();

    let rep = auto_done(&fx);

    assert!(rep.leaks.is_empty(), "{:?}", rep.leaks);
    let branches: Vec<&str> = rep
        .acknowledged_leaks
        .iter()
        .map(|l| l.branch.as_str())
        .collect();
    assert!(branches.contains(&"sib"), "{branches:?}");
    assert!(
        rep.behind_branches.iter().any(|(b, _)| b == "sib"),
        "{:?}",
        rep.behind_branches
    );
}

#[test]
fn a_conflict_reports_acknowledged_leaks_apart() {
    // 当前分支另有一个 commit 改了 B，与同事的 B 冲突：转手动跟进，泄漏照样拆开
    let fx = hybrid_with_colleague();
    local_only_on_a(&fx);
    write(&fx, B, "b-mine\n");
    commit_all(&fx, "我的 B");
    svn_cmd(&fx.wc(), &["revert", "--non-interactive", "--", B]);
    proceed_anyway(&fx, A, 1_000);
    fx.colleague_commits(B, "b2\n");
    svn_update(&fx, B);
    let _h = healthy();

    match follow(&fx.wc_str(), "op1").unwrap() {
        FollowOutcome::NeedsManual {
            leaks,
            acknowledged_leaks,
            ..
        } => {
            assert!(leaks.is_empty(), "{leaks:?}");
            assert_eq!(leak_paths(&acknowledged_leaks), vec![A.to_string()]);
        }
        other => panic!("应当转手动跟进：{other:?}"),
    }
}

// —— 2026-12-09 现场：跟进进行中用 TortoiseSVN 提交（计划 2026-12-09-follow-commit-during-follow.md）——

/// 第一次走到 `p` 时跑一次 `f`：重试时注入点会再走到，提交只做一次。
fn once_at(p: fault::Point, f: impl FnOnce() + 'static) -> fault::Armed {
    let mut f = Some(f);
    fault::call_at(p, move || {
        if let Some(f) = f.take() {
            f();
        }
    })
}

#[test]
fn a_file_committed_in_tortoise_after_the_recording_is_in_the_new_baseline() {
    // T1：r40269 在录制之后新增了文件，发布前复核只按录好的文件清单重算、没看到它，基线发布时缺这个
    // 文件，下一次跟进与分支上的同一个文件撞成 add/add
    let fx = hybrid_with_colleague();
    const N: &str = "Code/N.cs";
    write(&fx, N, "n1\n");
    commit_all(&fx, "新文件");
    fx.colleague_commits(B, "b2\n");
    svn_update(&fx, B);
    let _h = healthy();
    let wc = fx.wc();
    let _c = once_at(fault::Point::Prepared, move || {
        svn_cmd(&wc, &["add", "--non-interactive", "--", N]);
        svn_cmd(
            &wc,
            &["commit", "-m", "tortoise", "--non-interactive", "--", N],
        );
    });

    done(&fx);

    assert_eq!(show(&fx, "svn/base:Code/N.cs"), "n1");
    assert_eq!(show(&fx, "svn/base:Code/B.cs"), "b2");
}

#[test]
fn an_event_that_arrives_after_the_recording_started_is_kept() {
    // T2：截点原来取在读收件箱那一刻，晚于录制。录制开始之后才到的事件，这次的基线不一定含它，
    // 要留给下一次跟进
    let fx = hybrid_with_colleague();
    fx.colleague_commits(B, "b2\n");
    svn_update(&fx, B);
    let _h = healthy();
    let repo = fx.wc_str();
    let _c = once_at(fault::Point::Recorded, move || {
        write_event(
            &repo,
            &TsvnEvent {
                version: 1,
                kind: "post_commit".to_string(),
                at_ms: now_ms(),
                paths: vec![A.to_string()],
                revision: Some(99),
                error: None,
                warned: None,
                cleared: None,
            },
        )
        .unwrap();
    });

    done(&fx);

    assert_eq!(inbox_count(&fx), 1, "录制之后到的事件不能当成已处理");
}

// —— 2026-12-18 现场：SVN 提交开始于跟进进行中、结束于发布之后 ——
//
// 收尾快照原来记收尾那一刻，晚于提交开始；同一次跟进又把提交那一刻 HEAD 上的提交全部重写，reflog 也
// 认不出。两路线索同时失效，之后每次跟进都卡在同一个冲突上。

/// 只写 Pre：TortoiseSVN 的提交刚开始、还没完成。
fn commit_starts(repo: &str, rel: &str) {
    write_event(
        repo,
        &TsvnEvent {
            version: 1,
            kind: "pre_commit".to_string(),
            at_ms: now_ms(),
            paths: vec![rel.to_string()],
            revision: None,
            error: None,
            warned: None,
            cleared: None,
        },
    )
    .unwrap();
}

/// [`commit_starts`] 的那次提交完成。
fn commit_completes(fx: &SvnFixture, rel: &str) {
    let r = tortoise_commit(fx, rel);
    event(fx, "post_commit", now_ms(), &[rel], Some(r));
}

fn auto_holding(fx: &SvnFixture, opid: &str) -> Vec<String> {
    match follow_auto(&fx.wc_str(), opid).unwrap() {
        AutoFollowOutcome::Done { report } => {
            report.held_back.iter().map(|h| h.path.clone()).collect()
        }
        other => panic!("应当跟进：{other:?}"),
    }
}

fn mark_ms(fx: &SvnFixture) -> i64 {
    read_mark(&fx.wc_str()).unwrap().unwrap().at_ms.unwrap()
}

/// 本地提交在 A 第 3 行后加一行，同事改了紧挨着的第 2、3 行（重放必冲突，两端判定也不接），另改了 B。
/// 第一次自动跟进把 A 留在旧基线上；走到 `starts_at` 时用 TortoiseSVN 交 A 的提交开始，发布之后完成。
fn commit_overlapping_a_partial_follow(starts_at: fault::Point) {
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\nmine\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "加一行");
    fx.colleague_commits(A, "1\ns1\ns2\ns3\n4\n5\n6\n7\n8\n");
    fx.colleague_commits(B, "b2\n");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\n8\n");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    const MERGED: &str = "1\ns1\ns2\ns3\nmine\n4\n5\n6\n7\n8\n";
    write(&fx, A, MERGED);
    {
        let _h = healthy();
        let repo = fx.wc_str();
        let _c = once_at(starts_at, move || commit_starts(&repo, A));
        assert_eq!(auto_holding(&fx, "auto1"), vec![A.to_string()]);
    }
    commit_completes(&fx, A);
    let _h = healthy();

    assert!(auto_holding(&fx, "auto2").is_empty());

    assert_eq!(oid(&fx, "HEAD"), oid(&fx, "svn/base"), "那一行已在 SVN 上");
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), MERGED.trim_end());
}

#[test]
fn a_tortoise_commit_started_just_before_publishing_is_recognised_next_time() {
    commit_overlapping_a_partial_follow(fault::Point::Prepared);
}

#[test]
fn a_tortoise_commit_started_between_the_two_passes_is_recognised_next_time() {
    // 部分跟进准备两遍，第二遍重读 HEAD。HEAD 没变时用第一遍读到它的时刻
    commit_overlapping_a_partial_follow(fault::Point::Recorded);
}

/// A 的 SVN 提交（a3）已经开始之后，又提交了 git 的新工作 a4。a4 不在 SVN 上，跟进不能把它换掉：
/// 冲突块里分不清，换之前的核对拦不住，只能靠先后。
fn assert_a4_survives(fx: &SvnFixture) {
    match follow(&fx.wc_str(), "last").unwrap() {
        FollowOutcome::NeedsManual { files, .. } => {
            assert!(files.contains(&A.to_string()), "{files:?}")
        }
        other => panic!("应当 NeedsManual，a4 不能被换掉：{other:?}"),
    }
}

#[test]
fn work_committed_between_the_two_passes_is_not_taken_as_older_than_the_tortoise_commit() {
    // 第二遍重读的 HEAD 带着两遍之间的新提交，这时不能沿用第一遍的时刻
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    const C: &str = "Code/C.cs";
    fx.colleague_commits(C, "c1\n");
    svn_update(&fx, C);
    {
        let _h = healthy();
        done(&fx);
    }
    // B 冲突，逼出第二遍；C 正常跟进，第二遍才有东西可发布
    write(&fx, B, "b-mine\n");
    commit_all(&fx, "改 B");
    write(&fx, B, "b1\n");
    fx.colleague_commits(B, "b2\n");
    fx.colleague_commits(C, "c2\n");
    svn_update(&fx, B);
    svn_update(&fx, C);
    {
        let _h = healthy();
        let (repo, wc) = (fx.wc_str(), fx.wc());
        let _c = once_at(fault::Point::Recorded, move || {
            commit_starts(&repo, A);
            std::thread::sleep(std::time::Duration::from_millis(5));
            std::fs::write(wc.join(A), "a4\n").unwrap();
            run_git(&repo, &["commit", "-qm", "提交开始之后的新工作", "--", A]).unwrap();
        });
        assert_eq!(auto_holding(&fx, "auto1"), vec![B.to_string()]);
    }
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "a4", "第二遍带上了新提交");
    write(&fx, A, "a3\n");
    commit_completes(&fx, A);
    write(&fx, A, "a4\n");
    let _h = healthy();

    assert_a4_survives(&fx);
}

#[test]
fn work_committed_before_resuming_a_crashed_follow_is_not_taken_as_older() {
    // 崩在收尾，点「继续」之前又交了 SVN、又提交了新工作：补做收尾时 HEAD 已不是那次发布的顶端，
    // 不能配上准备时的时刻
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    write(&fx, "Code/L.cs", "local\n");
    commit_all(&fx, "别的本地工作");
    fx.colleague_commits(B, "b2\n");
    svn_update(&fx, B);
    {
        let _h = healthy();
        let _c = fault::crash_at(fault::Point::BeforeFinish);
        let repo = fx.wc_str();
        assert!(std::panic::catch_unwind(move || follow(&repo, "op1")).is_err());
    }
    write(&fx, A, "a3\n");
    commit_starts(&fx.wc_str(), A);
    commit_completes(&fx, A);
    std::thread::sleep(std::time::Duration::from_millis(5));
    write(&fx, A, "a4\n");
    git(&fx, &["commit", "-qm", "提交之后的新工作", "--", A]);
    let _h = healthy();
    match resume_follow(&fx.wc_str()).unwrap() {
        FollowOutcome::Done { .. } => {}
        other => panic!("应当补做完：{other:?}"),
    }

    assert_a4_survives(&fx);
}

#[test]
fn a_line_kept_by_one_follow_is_not_dropped_by_the_next() {
    // 独立 review：SVN 提交在读 HEAD 之后开始、扫描工作副本之前就完成了，已经在这次的新基线里。快照
    // 时刻早于它，事件也晚于截点、还留着。这次跟进核对出「mine 那一行没交上去」、特意保留；下一次不能
    // 再把它当成「快照之后的提交」：同事改到旁边时，冲突块里分不清，mine 会被静默换掉
    let fx = hybrid_with_colleague();
    set_me(&fx, "somebody-else");
    seed_lines(&fx, A);
    const LOCAL: &str = "1\n2\n3\nmine\n4\n5\n6\n7\nfinal\n";
    write(&fx, A, LOCAL);
    commit_all(&fx, "加一行，改第 8 行");
    {
        let _h = healthy();
        let (repo, wc) = (fx.wc_str(), fx.wc());
        let _c = once_at(fault::Point::HeadRead, move || {
            std::thread::sleep(std::time::Duration::from_millis(5));
            std::fs::write(wc.join(A), "1\n2\n3\n4\n5\n6\n7\nfinal\n").unwrap();
            commit_starts(&repo, A);
            let args = ["commit", "-m", "tortoise", "--non-interactive", "--", A];
            svn_cmd(&wc, &args);
            write_event(
                &repo,
                &TsvnEvent {
                    version: 1,
                    kind: "post_commit".to_string(),
                    at_ms: now_ms(),
                    paths: vec![A.to_string()],
                    revision: Some(3),
                    error: None,
                    warned: None,
                    cleared: None,
                },
            )
            .unwrap();
            std::fs::write(wc.join(A), LOCAL).unwrap();
        });
        done(&fx);
    }
    assert_eq!(youngest(&fx), 3, "事件里写的 revision 要对得上");
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), LOCAL.trim_end());
    assert_eq!(inbox_count(&fx), 2, "事件晚于截点，还在");

    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    fx.colleague_commits(A, "1\ns1\ns2\ns3\n4\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = healthy();

    match follow(&fx.wc_str(), "op2").unwrap() {
        FollowOutcome::NeedsManual { files, .. } => assert_eq!(files, vec![A.to_string()]),
        other => panic!("应当 NeedsManual，mine 不能被换掉：{other:?}"),
    }
}

#[test]
fn a_follow_that_took_disk_content_marks_the_moment_it_finished() {
    // 磁盘内容是准备途中读的，可能晚于读 HEAD：这时快照照旧记收尾那一刻。对照：没用磁盘内容的跟进记
    // 读 HEAD 的时刻，早于准备做完
    let prepared = std::rc::Rc::new(std::cell::Cell::new(0));
    let note = |p: &std::rc::Rc<std::cell::Cell<i64>>| {
        let p = p.clone();
        move || p.set(now_ms())
    };
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nmine\n");
    commit_all(&fx, "改第 8 行");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\n8\n");
    fx.colleague_commits(A, "1\n2\n3\n4\n5\n6\n7\nsvn\n");
    svn_update(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nsvn mine\n");
    {
        let _h = healthy();
        let (files, details, ready) = dialog(follow(&fx.wc_str(), "op1").unwrap());
        assert!(ready, "{details:?}");
        let _c = fault::call_at(fault::Point::Prepared, note(&prepared));
        let rep = click_disk(&fx, &files, &details);
        assert!(!rep.disk_resolved.is_empty());
    }
    assert!(mark_ms(&fx) >= prepared.get(), "用了磁盘内容");

    fx.colleague_commits(B, "b2\n");
    svn_update(&fx, B);
    let _h = healthy();
    let _c = fault::call_at(fault::Point::Prepared, note(&prepared));
    done(&fx);
    assert!(mark_ms(&fx) < prepared.get(), "没用磁盘内容");
}

#[test]
fn a_tortoise_commit_left_on_the_old_baseline_keeps_its_events() {
    // T2：现场 tau.py 被部分跟进留在 r40258，r40268 的事件却按时刻清掉了，下一次跟进认不出是自己的提交
    let fx = hybrid_with_colleague();
    write(&fx, A, "a3\n");
    let t = now_ms();
    hook_commit(&fx, A, t, t + 100);
    write(&fx, A, "a4\n");
    commit_all(&fx, "提交之后的新工作");
    fx.colleague_commits(B, "b2\n");
    svn_update(&fx, B);
    let _h = healthy();

    match follow_auto(&fx.wc_str(), "auto1").unwrap() {
        AutoFollowOutcome::Done { report } => {
            let held: Vec<&str> = report.held_back.iter().map(|h| h.path.as_str()).collect();
            assert_eq!(held, vec![A]);
        }
        other => panic!("应当部分跟进：{other:?}"),
    }

    assert_eq!(
        inbox_count(&fx),
        2,
        "A 留在旧基线上，它的 Pre / Post 都要留着"
    );
}

#[test]
fn every_commit_on_a_file_whose_tip_equals_svn_is_superseded() {
    // T3：现场 tau.py。前一个提交带着 SVN 上没有的调试行，单独核对不通过；后一个提交删掉调试行、改到
    // 与 SVN 相同。原来前一个照常重放、后一个被挡住，冲突。分支顶端与 SVN 版本一样，两个都换，变空丢掉
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "dbg\n2\n3\n4\n5\n6\n7\nmid\n");
    commit_all(&fx, "中间版本，带调试行");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    commit_all(&fx, "最终版");
    // 分支上还有别的本地工作：顶端与 SVN 不一样，不会整条直接落到基线上
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let rep = done(&fx);

    assert_eq!(rep.dropped.len(), 2, "{:?}", rep.dropped);
    assert!(rep.not_rewritten.is_empty(), "{:?}", rep.not_rewritten);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "1\n2\n3\n4\n5\n6\n7\nfinal");
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b-local");
}

#[test]
fn a_commit_shared_with_another_branch_is_not_superseded_by_this_tip() {
    // T3 自查：重放结果按 commit 跨分支共享（memo）。side 从带调试行的 C1 分出去，调试行在 side 上一直
    // 留着；按 work 的顶端整条换掉 C1，side 跟着重放就静默丢了调试行
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "dbg\n2\n3\n4\n5\n6\n7\nmid\n");
    commit_all(&fx, "中间版本，带调试行");
    git(&fx, &["branch", "side"]);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    commit_all(&fx, "最终版");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let _ = follow(&fx.wc_str(), "op1").unwrap();

    let side = show(&fx, "side:Code/A.cs");
    assert!(side.starts_with("dbg\n"), "side 上的调试行不能丢：{side}");
}

#[test]
fn a_commit_reached_only_through_the_mark_is_still_checked() {
    // 独立 review：失焦快照落在另一条分支 side 的 s1 上（s1 给 A 加了调试行），s1 不在当前分支上。
    // 整条换只对当前分支成立，s1 要照旧逐个核对；跳过核对的话 side 跟着重放，调试行静默丢掉
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    git(&fx, &["switch", "-q", "-c", "side"]);
    write(&fx, A, "dbg\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "side 上的调试行");
    mark_at(&fx, 1_000);
    git(&fx, &["switch", "-q", "-"]);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\n");
    commit_all(&fx, "最终版");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let _ = follow(&fx.wc_str(), "op1").unwrap();

    let side = show(&fx, "side:Code/A.cs");
    assert!(side.starts_with("dbg\n"), "side 上的调试行不能丢：{side}");
}

#[test]
fn a_whole_path_that_was_a_directory_earlier_does_not_break_the_follow() {
    // 第二轮独立 review：整条换原来给分支上每个 commit 都换这条路径，没碰过它的也算。前面的 commit 里它
    // 还是目录时，重放取条目报「不是文件」，整次跟进失败。目录那个 commit 在快照之后、不在线索里：
    // 改动之前它不换任何路径，照常重放（这里会是目录 / 文件冲突，交给冲突框），不能变成内部错误
    let fx = hybrid_with_colleague();
    const F: &str = "Code/F.cs";
    write(&fx, B, "b-early\n");
    commit_all(&fx, "快照之前的工作");
    mark_at(&fx, 1_000);
    std::fs::create_dir_all(fx.wc().join(F)).unwrap();
    write(&fx, "Code/F.cs/inner.cs", "inner\n");
    commit_all(&fx, "先是目录");
    std::fs::remove_dir_all(fx.wc().join(F)).unwrap();
    write(&fx, F, "f-final\n");
    commit_all(&fx, "目录换成文件");
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", F]);
    hook_commit(&fx, F, 2_000, 2_100);
    let _h = healthy();

    match follow(&fx.wc_str(), "op1").unwrap() {
        FollowOutcome::Done { .. } | FollowOutcome::NeedsManual { .. } => {}
        other => panic!("不能是内部错误：{other:?}"),
    }
}

// —— 修法 C：跟进前磁盘已等于 SVN 的冲突文件，冲突框里「用磁盘上的内容跟进」能用
// （决策日志 2026-12-12-follow-disk-equals-svn） ——

const FINAL: &str = "1\n2\n3\n4\n5\n6\n7\nfinal\n";

/// 工作区里除 `.git`、`.svn` 以外的每个文件：内容与修改时刻。跟进不写磁盘，前后必须完全相同。
fn wc_files(fx: &SvnFixture) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (Vec<u8>, std::time::SystemTime)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name == ".git" || name == ".svn" {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let mtime = e.metadata().unwrap().modified().unwrap();
                out.insert(rel, (std::fs::read(&p).unwrap(), mtime));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&fx.wc(), &fx.wc(), &mut out);
    out
}

/// 现场的形状：work 上 A 只有两个落后的中间版本（C1 带调试行 B、最后一行 mid1；C2 删了调试行、
/// 最后一行 mid2），另有一个别的本地提交；磁盘上是最终版（没提交给 git），用 TortoiseSVN 交了。
/// 分支顶端 ≠ SVN，C1 单独核对不通过（调试行不在 SVN 上），重放在最后一行冲突，C2 接着也冲突。
/// 返回 (C1, C2)。
fn behind_with_final_on_disk(fx: &SvnFixture) -> (String, String) {
    seed_lines(fx, A);
    write(fx, A, "1\n2\nB\n3\n4\n5\n6\n7\nmid1\n");
    let c1 = commit_all(fx, "中间版本一，带调试行");
    write(fx, A, "1\n2\n3\n4\n5\n6\n7\nmid2\n");
    let c2 = commit_all(fx, "中间版本二");
    write(fx, B, "b-local\n");
    commit_all(fx, "别的本地工作");
    write(fx, A, FINAL);
    mark_at(fx, 1_000);
    hook_commit(fx, A, 2_000, 2_100);
    (c1, c2)
}

fn porcelain(fx: &SvnFixture, rel: &str) -> String {
    git(fx, &["status", "--porcelain", "--", rel])
}

/// 冲突框：(`files`, `details`, `disk_ready`)。不是冲突框就失败。
fn dialog(o: FollowOutcome) -> (Vec<String>, Vec<ConflictDetail>, bool) {
    match o {
        FollowOutcome::NeedsManual {
            files,
            details,
            disk_ready,
            stale_disk,
            ..
        } => {
            assert!(!stale_disk);
            (files, details, disk_ready)
        }
        other => panic!("应当 NeedsManual：{other:?}"),
    }
}

/// 冲突框里标成「磁盘上就是 SVN 的新版本」的文件，与前端 `FollowConflictModel.sameAsSvn` 同样取法。
fn same_listed(details: &[ConflictDetail]) -> Vec<String> {
    details
        .iter()
        .filter(|d| d.disk == Some(DiskVerdict::SameAsSvn))
        .map(|d| d.path.clone())
        .collect()
}

/// 冲突框里点「用磁盘上的内容跟进」：交回冲突框列过的文件、对比用的新基线、标成 SVN 版本的文件。
fn click_disk_raw(fx: &SvnFixture, files: &[String], details: &[ConflictDetail]) -> FollowOutcome {
    let base = oid(fx, "svn/base");
    follow_with_disk(&fx.wc_str(), "op2", files, &base, &same_listed(details))
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
        .0
}

fn click_disk(fx: &SvnFixture, files: &[String], details: &[ConflictDetail]) -> FollowReport {
    match click_disk_raw(fx, files, details) {
        FollowOutcome::Done { report } => *report,
        other => panic!("点了磁盘按钮应当 Done：{other:?}"),
    }
}

#[test]
fn intermediate_commits_can_follow_the_disk_when_it_equals_svn() {
    // 现场：分支顶端 ≠ SVN、每个提交单独核对都不通过，重放冲突；磁盘内容判定原来以「分支上有 2 个提交
    // 改过它」拒绝，只剩手动跟进（连撞 20 轮）。跟进前磁盘 = 新基线：冲突框给磁盘按钮，A 只列一次；
    // 不点就什么都不换。点了之后不冲突，两个中间版本变空丢掉，磁盘一个字节、一个修改时刻都不变
    let fx = hybrid_with_colleague();
    let (c1, c2) = behind_with_final_on_disk(&fx);
    let _h = healthy();
    let before = wc_files(&fx);
    let head = oid(&fx, "HEAD");

    let (files, details, ready) = dialog(follow(&fx.wc_str(), "op1").unwrap());

    assert!(ready, "{details:?}");
    assert_eq!(files, vec![A.to_string()]);
    assert_eq!(details.len(), 1, "{details:?}");
    assert_eq!(details[0].disk, Some(DiskVerdict::SameAsSvn));
    assert_eq!(details[0].commit.as_deref(), Some(c1.as_str()));
    assert_eq!(oid(&fx, "HEAD"), head, "不点按钮，分支不动");

    let rep = click_disk(&fx, &files, &details);

    assert!(
        rep.dropped.contains(&c1) && rep.dropped.contains(&c2),
        "{:?}",
        rep.dropped
    );
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), FINAL.trim_end());
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b-local");
    assert_eq!(wc_files(&fx), before, "跟进不能动磁盘");
    assert_eq!(porcelain(&fx, A), "", "跟进之后 A 应当是干净的");
}

#[test]
fn auto_follow_does_not_drop_commits_because_the_disk_equals_svn() {
    // 冲突要人判断（设计 2026-11-25 方案 C 否决、条件 7）：自动跟进照旧停下，一个 ref 都不动
    let fx = hybrid_with_colleague();
    behind_with_final_on_disk(&fx);
    let _h = healthy();
    let head = oid(&fx, "HEAD");

    match auto(&fx) {
        AutoFollowOutcome::Skipped { conflict, .. } => assert!(conflict.is_some()),
        other => panic!("应当停下：{other:?}"),
    }
    assert_eq!(oid(&fx, "HEAD"), head);
}

#[test]
fn feature_reverted_and_rewritten_with_the_tip_equal_to_svn_follows_without_a_dialog() {
    // 对照（0.10.8 已能处理）：加功能 → git revert → 重写，最终版交 SVN。分支顶端 = SVN，
    // 走 F2 ① 的「顶端 = 新基线」整条换，不冲突，三个提交都换掉、变空丢掉
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfeature\n");
    let c1 = commit_all(&fx, "加功能");
    git(&fx, &["revert", "--no-edit", &c1]);
    let c2 = oid(&fx, "HEAD");
    write(&fx, A, FINAL);
    let c3 = commit_all(&fx, "重写");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();
    let before = wc_files(&fx);

    let rep = done(&fx);

    assert!(rep.not_rewritten.is_empty(), "{:?}", rep.not_rewritten);
    for c in [&c1, &c2, &c3] {
        assert!(rep.dropped.contains(c), "{c} 应当丢掉：{:?}", rep.dropped);
    }
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), FINAL.trim_end());
    assert_eq!(wc_files(&fx), before);
}

#[test]
fn the_disk_button_stays_off_when_the_disk_has_more_than_svn() {
    // 反例：交完 SVN 之后磁盘上又改了（没交），磁盘 ≠ 新基线。与改动之前相同：两个提交改过它，
    // 分不出磁盘内容该归到哪个，不给磁盘按钮
    let fx = hybrid_with_colleague();
    behind_with_final_on_disk(&fx);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nfinal\nlocal\n");
    let _h = healthy();
    let before = wc_files(&fx);

    let (files, details, ready) = dialog(follow(&fx.wc_str(), "op1").unwrap());

    assert!(!ready);
    assert_eq!(files, vec![A.to_string()]);
    match &details[0].disk {
        Some(DiskVerdict::Refused { reason }) => {
            assert!(reason.contains("2 个提交改过它"), "{reason}")
        }
        other => panic!("应当不能用：{other:?}"),
    }
    assert_eq!(wc_files(&fx), before);
}

#[test]
fn a_change_undone_on_disk_leaves_the_history_only_after_the_click() {
    // 语义代价（设计 2026-12-11 §6）：C1 在第一行加了 mine、最后一行改成 x；用户为了只提交最后一行，
    // 临时把 mine 从磁盘上撤掉、最后一行改成 final 交了 TortoiseSVN（「部分提交」）。磁盘 = SVN，
    // 和现场分不开。不点按钮时 mine 留在分支上；点了，C1 整个去掉，mine 只在原来的提交和 reflog 里
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "mine\n2\n3\n4\n5\n6\n7\nx\n");
    let c1 = commit_all(&fx, "改了两处");
    let branch = git(&fx, &["symbolic-ref", "--short", "HEAD"]);
    write(&fx, A, FINAL);
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();
    let before = wc_files(&fx);

    let (files, details, ready) = dialog(follow(&fx.wc_str(), "op1").unwrap());
    assert!(ready, "{details:?}");
    assert_eq!(details[0].disk, Some(DiskVerdict::SameAsSvn));
    assert!(
        show(&fx, "HEAD:Code/A.cs").starts_with("mine\n"),
        "不点不换"
    );

    let rep = click_disk(&fx, &files, &details);

    assert!(rep.dropped.contains(&c1), "{:?}", rep.dropped);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), FINAL.trim_end());
    assert_eq!(wc_files(&fx), before);
    assert!(show(&fx, &format!("{c1}:Code/A.cs")).starts_with("mine\n"));
    let reflog = git(&fx, &["reflog", "--format=%H", &branch]);
    assert!(
        reflog.lines().any(|l| l == c1),
        "原来的分支顶端应当还在 reflog 里：{reflog}"
    );
}

#[test]
fn a_later_commit_touching_another_part_of_the_file_keeps_the_disk_button_off() {
    // C1 改最后一行（冲突），C2 只改第一行（重放不冲突，叠在 SVN 版本上）。按 SVN 版本解决 C1 之后，
    // 分支上的 A = SVN 版本 + C2 的第一行，不是磁盘上的样子；冲突框不能说「会变成磁盘上的样子、改动会
    // 去掉」，所以不给按钮，硬点也什么都不动（2026-12-12 独立 review 第 1 条）
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    // 调试行 B 不在 SVN 上：C1 单独核对不通过，不会被整个换掉
    write(&fx, A, "1\n2\n3\n4\nB\n5\n6\n7\nmid1\n");
    commit_all(&fx, "中间版本一，带调试行");
    write(&fx, A, "one\n2\n3\n4\nB\n5\n6\n7\nmid1\n");
    commit_all(&fx, "只改第一行");
    write(&fx, A, FINAL);
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();
    let head = oid(&fx, "HEAD");

    let (files, details, ready) = dialog(follow(&fx.wc_str(), "op1").unwrap());
    assert!(!ready, "{details:?}");
    match &details[0].disk {
        Some(DiskVerdict::Refused { reason }) => {
            assert!(reason.contains("别的提交改过这个文件"), "{reason}")
        }
        other => panic!("应当不能用：{other:?}"),
    }

    let (_, again, ready) = dialog(click_disk_raw(&fx, &files, &details));
    assert!(!ready, "{again:?}");
    assert_eq!(oid(&fx, "HEAD"), head, "什么都没动");
}

#[test]
fn a_local_only_commit_is_not_resolved_to_svn_by_the_disk() {
    // Local-Only 提交冲突、磁盘 = SVN（磁盘上没有补丁）：用 SVN 那一边等于把补丁丢掉，不给磁盘按钮
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\npatch\n");
    let l = commit_all(&fx, L_MSG);
    write(&fx, A, FINAL);
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let (_, details, ready) = dialog(follow(&fx.wc_str(), "op1").unwrap());

    assert!(!ready);
    assert_eq!(details[0].commit.as_deref(), Some(l.as_str()));
    match &details[0].disk {
        Some(DiskVerdict::Refused { reason }) => assert!(reason.contains("Local-Only"), "{reason}"),
        other => panic!("应当不能用：{other:?}"),
    }
}

#[test]
fn a_branch_sharing_an_intermediate_commit_keeps_its_content_after_the_click() {
    // 按磁盘解决的结果不进跨分支共享的重放结果（`ReplayOpts::resolved`）：side 从带调试行的 C1 分出去，
    // 点了按钮之后 side 上的调试行还在
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\nB\n3\n4\n5\n6\n7\nmid1\n");
    commit_all(&fx, "中间版本一，带调试行");
    git(&fx, &["branch", "side"]);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nmid2\n");
    commit_all(&fx, "中间版本二");
    write(&fx, A, FINAL);
    mark_at(&fx, 1_000);
    hook_commit(&fx, A, 2_000, 2_100);
    let _h = healthy();

    let (files, details, ready) = dialog(follow(&fx.wc_str(), "op1").unwrap());
    assert!(ready);
    click_disk(&fx, &files, &details);

    assert_eq!(show(&fx, "HEAD:Code/A.cs"), FINAL.trim_end());
    let side = show(&fx, "side:Code/A.cs");
    assert!(side.contains("\nB\n"), "side 上的调试行不能丢：{side}");
}

#[test]
fn a_file_deleted_on_disk_and_in_svn_still_follows() {
    // 两边都没有这个文件：work 上改过 D 的中间版本，磁盘上删掉并用 TortoiseSVN 提交了删除。改动之前
    // 就能跟（逐个核对把删除当整个文件的操作放行），修法 C 不另开分支；钉住它不退化（决策日志）
    const D: &str = "Code/D.cs";
    let fx = hybrid_with_colleague();
    write(&fx, D, "1\n2\n3\n4\n5\n6\n7\n8\n");
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", D]);
    tortoise_commit(&fx, D);
    {
        let _h = healthy();
        done(&fx);
    }
    write(&fx, D, "1\n2\n3\n4\n5\n6\n7\nmid\n");
    let c1 = commit_all(&fx, "中间版本");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    // 磁盘上还是中间版本，svn 要 --force 才肯删
    svn_cmd(
        &fx.wc(),
        &["delete", "--force", "--non-interactive", "--", D],
    );
    mark_at(&fx, 1_000);
    hook_commit(&fx, D, 2_000, 2_100);
    let _h = healthy();
    let before = wc_files(&fx);

    let rep = done(&fx);

    assert!(rep.dropped.contains(&c1), "{:?}", rep.dropped);
    assert_eq!(git(&fx, &["ls-tree", "HEAD", "--", D]), "");
    assert_eq!(wc_files(&fx), before);
}

// ---- 抵消掉的 Local-Only Revert（钩子认定，跟进沿用） ----

const REVERT_MSG: &str = "Revert \"本地补丁\"\n\nLocal-Only: true";

/// A 是 9 行的文件，基线已经跟上：功能与补丁离得远，重放本身不冲突。
fn nine_line_a() -> (SvnFixture, String) {
    let fx = hybrid_with_colleague();
    let base: String = (1..=9).map(|i| format!("a{i}\n")).collect();
    fx.colleague_commits(A, &base);
    svn_update(&fx, A);
    let _h = healthy();
    auto_done(&fx);
    (fx, base)
}

/// 补丁 → 它的 Revert → 第 9 行的功能。
fn patch_revert_feature(fx: &SvnFixture, base: &str) {
    write(fx, A, &base.replace("a1\n", "a1-log\n"));
    commit_all(fx, L_MSG);
    write(fx, A, base);
    commit_all(fx, REVERT_MSG);
    write(fx, A, &base.replace("a9\n", "a9 feature\n"));
    commit_all(fx, "F: 功能");
}

#[test]
fn reverted_patch_passes_the_hook_and_auto_follow() {
    let (fx, base) = nine_line_a();
    patch_revert_feature(&fx, &base);
    assert_eq!(hook_check(&fx, &[A], 500), 0);
    hook_commit(&fx, A, 1_000, 2_000);
    let _h = healthy();
    let rep = auto_done(&fx);
    assert!(rep.leaks.is_empty(), "{:?}", rep.leaks);
    assert!(rep.acknowledged_leaks.is_empty());
}

#[test]
fn reverted_patch_without_a_hook_verdict_still_stops_auto_follow() {
    // 没有 Check-commit 的结论（绕过钩子提交）：跟进看不到提交那一刻的 SVN BASE，照旧拦
    let (fx, base) = nine_line_a();
    patch_revert_feature(&fx, &base);
    hook_commit(&fx, A, 1_000, 2_000);
    let _h = healthy();
    auto_skipped(&fx);
}

#[test]
fn revert_undoing_a_colleague_change_picked_up_by_the_patch_is_blocked() {
    // 同事改了 A，svn update 拿到磁盘上，还没跟进。补丁把同事的改动一起收了进去，它的 Revert 就把
    // 旧内容写了回来，提交上去会撤销同事的改动
    let (fx, base) = nine_line_a();
    fx.colleague_commits(A, &base.replace("a5\n", "a5 colleague\n"));
    svn_update(&fx, A);
    patch_revert_feature(&fx, &base);
    assert_eq!(hook_check(&fx, &[A], 500), 1);
}

#[test]
fn revert_is_blocked_when_the_working_copy_base_is_older_than_the_baseline() {
    // BASE 与基线内容不同、revision 却更小（退回旧版本，或 switch 到别的分支）：比 revision 认不出来
    let (fx, base) = nine_line_a();
    patch_revert_feature(&fx, &base);
    svn_cmd(
        &fx.wc(),
        &[
            "update",
            "-r1",
            "--accept",
            "mine-full",
            "--non-interactive",
            "--",
            A,
        ],
    );
    write(&fx, A, &base.replace("a9\n", "a9 feature\n"));
    assert_eq!(hook_check(&fx, &[A], 500), 1);
}

#[test]
fn revert_on_a_branch_behind_the_baseline_is_blocked_when_it_undoes_a_colleague_change() {
    // 跟进只发布了基线、分支没动（例如别的文件重放冲突）：SVN BASE 与 svn/base 一致，都有同事的改动，
    // 但分支是从更早的基线分出来的。补丁把同事的改动收了进去，Revert 又写回旧内容
    let (fx, base) = nine_line_a();
    let theirs = base.replace("a5\n", "a5 colleague\n");
    fx.colleague_commits(A, &theirs);
    svn_update(&fx, A);
    let work = git(&fx, &["symbolic-ref", "--short", "HEAD"]);
    git(&fx, &["checkout", "-q", "--detach", "svn/base"]);
    write(&fx, A, &theirs);
    let new_base = commit_all(&fx, "新基线");
    git(&fx, &["update-ref", "refs/heads/svn/base", &new_base]);
    git(&fx, &["checkout", "-q", &work]);

    patch_revert_feature(&fx, &base);
    assert_eq!(hook_check(&fx, &[A], 500), 1);
}

// ---- 手动跟进沿用冲突框那次 F2 ① 的结论 ----

/// A：git 里只提交了中间版，最终版从工作区直接用 TortoiseSVN 提交（两端判定认不出，只有 F2 ①
/// 认得）。B：与同事真冲突。跟一次，冲突框只列 B。
fn conflict_on_b_with_a_superseded(fx: &SvnFixture) -> fault::Armed {
    seed_lines(fx, A);
    seed_lines(fx, B);
    write(fx, A, "1\n2\n3\n4\n5\n6\n7\nmid\n");
    commit_all(fx, "中间版本");
    write(fx, B, "mine\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(fx, "改 B");
    svn_cmd(&fx.wc(), &["revert", "--non-interactive", "--", B]);
    write(fx, A, FINAL);
    mark_at(fx, 1_000);
    hook_commit(fx, A, 2_000, 2_100);
    fx.colleague_commits(B, "svn\n2\n3\n4\n5\n6\n7\n8\n");
    svn_update(fx, B);
    // `seed_lines` 里的注入释放时会清掉外层的，所以造完现场才注入
    let h = healthy();
    let (files, _, _) = dialog(follow(&fx.wc_str(), "op1").unwrap());
    assert_eq!(files, vec![B.to_string()]);
    h
}

fn manual_conflicts(fx: &SvnFixture) -> Vec<String> {
    match manual_follow(&fx.wc_str(), "mf1").unwrap() {
        SyncInOutcome::RebaseConflict { files } => files,
        other => panic!("手动跟进的 rebase 应当停住：{other:?}"),
    }
}

#[test]
fn manual_follow_keeps_what_the_conflict_box_already_superseded() {
    let fx = hybrid_with_colleague();
    let _h = conflict_on_b_with_a_superseded(&fx);
    // 基线已发布，jkk 再失焦一次：新快照盖掉旧的，此刻重算 F2 ① 已经认不出 A
    write_mark(&fx.wc_str()).unwrap();

    assert_eq!(manual_conflicts(&fx), vec![B.to_string()]);

    write(&fx, B, "svn\n2\n3\n4\n5\n6\n7\n8\n");
    git(&fx, &["add", "--", B]);
    match continue_sync(&fx.wc_str()).unwrap() {
        SyncInOutcome::Done { .. } => {}
        other => panic!("应当完成：{other:?}"),
    }
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), FINAL.trim());
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "svn\n2\n3\n4\n5\n6\n7\n8");
    assert_eq!(std::fs::read_to_string(fx.wc().join(A)).unwrap(), FINAL);
}

#[test]
fn manual_follow_ignores_the_superseded_record_after_a_new_commit() {
    // 冲突框之后又提交了：那次的结论不再适用，退回原样 pick，让人在 A 上判断
    let fx = hybrid_with_colleague();
    let _h = conflict_on_b_with_a_superseded(&fx);
    git(&fx, &["commit", "--allow-empty", "-qm", "之后的提交"]);

    assert_eq!(manual_conflicts(&fx), vec![A.to_string()]);
}

#[test]
fn manual_follow_ignores_the_superseded_record_on_another_branch() {
    // 同一个 HEAD、换了分支名：分支是核对的一部分
    let fx = hybrid_with_colleague();
    let _h = conflict_on_b_with_a_superseded(&fx);
    git(&fx, &["checkout", "-qb", "other"]);

    assert_eq!(manual_conflicts(&fx), vec![A.to_string()]);
}

#[test]
fn a_broken_superseded_record_does_not_stop_manual_follow() {
    let fx = hybrid_with_colleague();
    let _h = conflict_on_b_with_a_superseded(&fx);
    let p = fx.wc().join(".git/mygitclient/follow-superseded.json");
    assert!(p.is_file(), "冲突框应当记下替换清单");
    std::fs::write(p, "{坏的").unwrap();

    assert_eq!(manual_conflicts(&fx), vec![A.to_string()]);
}

#[test]
fn following_again_keeps_what_the_first_conflict_box_superseded() {
    // 关掉冲突框、切出去看一眼（失焦重写快照）、再点「跟进」：重算认不出 A，但第一次的结论还适用
    let fx = hybrid_with_colleague();
    let _h = conflict_on_b_with_a_superseded(&fx);
    write_mark(&fx.wc_str()).unwrap();

    let (files, _, _) = dialog(follow(&fx.wc_str(), "op2").unwrap());

    assert_eq!(files, vec![B.to_string()]);
    assert_eq!(manual_conflicts(&fx), vec![B.to_string()]);
}

/// B 的冲突之后，分支上还有「目录换成同名文件」的提交，那个文件已经用 TortoiseSVN 提交。对象层停在 B，
/// 没走到它；手动跟进造 C' 时才发现换不了，要退回原样 pick，不能整个报错、每次都起不来。
/// `committed` 是 git 里提交的内容，交上 SVN 的总是 `f-final`。
fn manual_follow_past_a_directory_turned_file(committed: &str) {
    const F: &str = "Code/F.cs";
    let fx = hybrid_with_colleague();
    seed_lines(&fx, B);
    write(&fx, B, "mine\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "改 B");
    svn_cmd(&fx.wc(), &["revert", "--non-interactive", "--", B]);
    // 撤回只在磁盘上，别让后面的 `git add -A` 把它提交进去
    git(&fx, &["update-index", "--assume-unchanged", "--", B]);
    std::fs::create_dir_all(fx.wc().join(F)).unwrap();
    write(&fx, "Code/F.cs/inner.cs", "inner\n");
    commit_all(&fx, "先是目录");
    std::fs::remove_dir_all(fx.wc().join(F)).unwrap();
    write(&fx, F, committed);
    commit_all(&fx, "目录换成文件");
    write(&fx, F, "f-final\n");
    git(&fx, &["update-index", "--no-assume-unchanged", "--", B]);
    mark_at(&fx, 1_000);
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", F]);
    hook_commit(&fx, F, 2_000, 2_100);
    fx.colleague_commits(B, "svn\n2\n3\n4\n5\n6\n7\n8\n");
    svn_update(&fx, B);
    let _h = healthy();
    let (files, _, _) = dialog(follow(&fx.wc_str(), "op1").unwrap());
    assert!(files.contains(&B.to_string()), "{files:?}");

    assert_eq!(manual_conflicts(&fx), vec![B.to_string()]);
}

#[test]
fn a_directory_turned_into_an_intermediate_file_does_not_block_manual_follow() {
    // 只有 F2 ① 命中
    manual_follow_past_a_directory_turned_file("f-mid\n");
}

#[test]
fn a_directory_turned_into_the_svn_file_does_not_block_manual_follow() {
    // 内容等于 SVN 版本：快照规则也命中
    manual_follow_past_a_directory_turned_file("f-final\n");
}

#[test]
fn a_commit_replayed_as_is_does_not_keep_paths_it_never_changed() {
    // 「目录换成文件」的提交换不成、原样重放，它没改过 A；后面那个提交在 A 上照样要换，
    // 否则解完 B 又在 A 上停住
    const F: &str = "Code/F.cs";
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    seed_lines(&fx, B);
    write(&fx, B, "mine\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "改 B");
    svn_cmd(&fx.wc(), &["revert", "--non-interactive", "--", B]);
    // 撤回只在磁盘上，别让后面的 `git add -A` 把它提交进去
    git(&fx, &["update-index", "--assume-unchanged", "--", B]);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nmid1\n");
    commit_all(&fx, "A 的中间版本 1");
    std::fs::create_dir_all(fx.wc().join(F)).unwrap();
    write(&fx, "Code/F.cs/inner.cs", "inner\n");
    commit_all(&fx, "先是目录");
    std::fs::remove_dir_all(fx.wc().join(F)).unwrap();
    write(&fx, F, "f-final\n");
    commit_all(&fx, "目录换成文件");
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nmid2\n");
    commit_all(&fx, "A 的中间版本 2");
    git(&fx, &["update-index", "--no-assume-unchanged", "--", B]);
    mark_at(&fx, 1_000);
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", F]);
    hook_commit(&fx, F, 2_000, 2_100);
    write(&fx, A, FINAL);
    hook_commit(&fx, A, 2_200, 2_300);
    fx.colleague_commits(B, "svn\n2\n3\n4\n5\n6\n7\n8\n");
    svn_update(&fx, B);
    let _h = healthy();
    let (files, _, _) = dialog(follow(&fx.wc_str(), "op1").unwrap());
    assert_eq!(files, vec![B.to_string()]);

    // 每次停住都取新基线那一边。B 与目录 / 文件那两处冲突是真的，A 不该出现
    let mut out = manual_follow(&fx.wc_str(), "mf1").unwrap();
    let mut stops = 0;
    while let SyncInOutcome::RebaseConflict { files } = &out {
        assert!(!files.contains(&A.to_string()), "停在了 A：{files:?}");
        stops += 1;
        assert!(stops < 6, "一直停在 {files:?}");
        git(&fx, &["read-tree", "--reset", "-u", "HEAD"]);
        out = continue_sync(&fx.wc_str()).unwrap();
    }
    assert!(stops > 0, "至少要在 B 上停一次：{out:?}");
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), FINAL.trim());
}

#[test]
fn a_conflict_box_on_another_branch_keeps_this_branch_record() {
    let fx = hybrid_with_colleague();
    let _h = conflict_on_b_with_a_superseded(&fx);
    let mine = git(&fx, &["symbolic-ref", "--short", "HEAD"]);
    write_mark(&fx.wc_str()).unwrap();
    // 另一条分支上也弹一次冲突框：线索已经被盖掉，它存下的是空清单
    git(&fx, &["checkout", "-qb", "other"]);
    let (files, _, _) = dialog(follow(&fx.wc_str(), "op2").unwrap());
    assert_eq!(files, vec![A.to_string(), B.to_string()]);

    git(&fx, &["checkout", "-q", &mine]);

    assert_eq!(manual_conflicts(&fx), vec![B.to_string()]);
}

// ---- 抵消掉的 Local-Only Revert：文件是同事改的，本机没有 Check-commit 事件 ----

/// A 先跟进到同事提交的 `base` 版本，分支上再来一个 Local-Only 补丁和它的 Revert。返回 Revert 的 OID。
fn patched_then_reverted(fx: &SvnFixture, base: &str, patched: &str) -> String {
    fx.colleague_commits(A, base);
    svn_update(fx, A);
    done(fx);
    write(fx, A, patched);
    commit_all(fx, L_MSG);
    write(fx, A, base);
    commit_all(fx, REVERT_MSG)
}

/// 以 `author` 的名义在同事的工作副本里提交（file:// 认 `--username`）。
fn commit_as(fx: &SvnFixture, author: &str, content: &str) {
    svn_cmd(&fx.wc2(), &["update", "--non-interactive"]);
    std::fs::write(fx.wc2().join(A), content).unwrap();
    svn_cmd(
        &fx.wc2(),
        &[
            "commit",
            "-m",
            "x",
            "--username",
            author,
            "--non-interactive",
        ],
    );
}

const LINES: &str = "1\n2\n3\n4\nlog\n6\n7\n8\n9\n";
const PATCHED: &str = "1\n2\n3\n4\n//log\n6\n7\n8\n9\n";
const THEIRS: &str = "1\n2\n3\n4\nlog\n6\n7\n8\nnine\n";

#[test]
fn a_cancelled_revert_does_not_stop_auto_follow_when_only_colleagues_changed_the_file() {
    let fx = hybrid_with_colleague();
    set_me(&fx, "alice");
    patched_then_reverted(&fx, LINES, PATCHED);
    commit_as(&fx, "bob", THEIRS);
    svn_update(&fx, A);

    // 钩子健不健康都一样：这条判定不靠本机事件
    let _h = healthy();
    let rep = auto_done(&fx);

    assert!(rep.leaks.is_empty(), "{:?}", rep.leaks);
    assert!(rep.held_back.is_empty(), "{:?}", rep.held_back);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), THEIRS.trim());
}

#[test]
fn a_cancelled_revert_is_still_reported_when_i_committed_the_file_in_between() {
    // 我绕过钩子提交过，之后同事又改了一次：只看最后一个作者会漏掉我那次
    let fx = hybrid_with_colleague();
    set_me(&fx, "Alice"); // 大小写不同也认作同一个人：认错的方向是多报
    let r = patched_then_reverted(&fx, LINES, PATCHED);
    commit_as(&fx, "alice", "one\n2\n3\n4\nlog\n6\n7\n8\n9\n");
    commit_as(&fx, "bob", "one\n2\n3\n4\nlog\n6\n7\n8\nnine\n");
    svn_update(&fx, A);
    let _h = healthy();

    auto_skipped(&fx);
    assert!(done(&fx).leaks.iter().any(|l| l.commit == r));
}

#[test]
fn a_cancelled_revert_is_still_reported_when_the_file_was_deleted_and_added_back() {
    // 删掉再加回来之后，svn log 只给加回来以后的提交，我更早的那次看不见
    let fx = hybrid_with_colleague();
    set_me(&fx, "alice");
    patched_then_reverted(&fx, LINES, PATCHED);
    commit_as(&fx, "alice", "one\n2\n3\n4\nlog\n6\n7\n8\n9\n");
    svn_cmd(&fx.wc2(), &["update", "--non-interactive"]);
    svn_cmd(&fx.wc2(), &["rm", "--non-interactive", "Code/A.cs"]);
    svn_cmd(
        &fx.wc2(),
        &[
            "commit",
            "-m",
            "rm",
            "--username",
            "bob",
            "--non-interactive",
        ],
    );
    std::fs::write(fx.wc2().join(A), THEIRS).unwrap();
    svn_cmd(&fx.wc2(), &["add", "--non-interactive", "Code/A.cs"]);
    svn_cmd(
        &fx.wc2(),
        &[
            "commit",
            "-m",
            "add",
            "--username",
            "bob",
            "--non-interactive",
        ],
    );
    svn_update(&fx, A);
    let _h = healthy();

    auto_skipped(&fx);
}

#[test]
fn a_patch_that_was_not_reverted_is_still_reported_when_a_colleague_committed_it() {
    // 没有 Revert：同事把同样的内容提交上去，补丁确实在服务器上了，照报
    let fx = hybrid_with_colleague();
    set_me(&fx, "alice");
    local_only_on_a(&fx);
    commit_as(&fx, "bob", "a-log\n");
    svn_update(&fx, A);
    let _h = healthy();

    auto_skipped(&fx);
}

#[test]
fn a_revert_that_undoes_a_colleague_change_is_still_reported() {
    // 同事的改动已经 svn update 到磁盘、还没跟进时，补丁把它一起收了进去，Revert 又一起撤掉。两个提交
    // 仍然正好抵消，服务器上也只有同事的提交，但在新基线上重演会把同事那行改回去
    let fx = hybrid_with_colleague();
    set_me(&fx, "alice");
    fx.colleague_commits(A, LINES);
    svn_update(&fx, A);
    done(&fx);
    commit_as(&fx, "bob", THEIRS);
    svn_update(&fx, A);
    write(&fx, A, &THEIRS.replace("log", "//log"));
    commit_all(&fx, L_MSG);
    write(&fx, A, LINES);
    let r = commit_all(&fx, REVERT_MSG);
    let _h = healthy();

    auto_skipped(&fx);
    assert!(done(&fx).leaks.iter().any(|l| l.commit == r));
}

#[test]
fn a_cancelled_revert_is_still_reported_when_the_external_moved_to_another_url() {
    // external 从 v1 换到 v2：v1 上只有同事的提交，v2 上更早有我的一次。不能拿缓存里 v1 的地址去问，
    // 也不能只看 v2 在这个区间里的提交
    const F: &str = "Code/Vendor/F.cs";
    let fx = hybrid_with_colleague();
    set_me(&fx, "alice");
    let repo = svn_fixtures::file_url(&fx.repo());
    let wc2 = fx.wc2();
    let ci = |who: &str| {
        svn_cmd(
            &wc2,
            &["commit", "-m", "x", "--username", who, "--non-interactive"],
        );
        svn_cmd(&wc2, &["update", "--non-interactive"]);
    };
    let point_to = |v: &str| {
        let prop = fx.path().join("ext.txt");
        std::fs::write(&prop, format!("^/libs/{v} Vendor\n")).unwrap();
        let prop = prop.to_string_lossy().to_string();
        svn_cmd(&wc2, &["propset", "svn:externals", "-F", &prop, "Code"]);
    };
    svn_cmd(&wc2, &["update", "--non-interactive"]);
    for v in ["v1", "v2"] {
        std::fs::create_dir_all(wc2.join("libs").join(v)).unwrap();
        std::fs::write(wc2.join("libs").join(v).join("F.cs"), LINES).unwrap();
    }
    svn_cmd(&wc2, &["add", "libs", "--non-interactive"]);
    ci("bob");
    std::fs::write(wc2.join("libs/v2/F.cs"), LINES.replace('1', "one")).unwrap();
    ci("alice");
    point_to("v1");
    ci("bob");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    done(&fx);
    write(&fx, F, PATCHED);
    commit_all(&fx, L_MSG);
    write(&fx, F, LINES);
    commit_all(&fx, REVERT_MSG);
    // 打开过文件历史：缓存里是 v1 的地址
    let units = app_lib::engine::svn_wc::units_cached(&fx.wc_str()).unwrap();
    assert!(
        units.iter().any(|u| u.url == format!("{repo}/libs/v1")),
        "{units:?}"
    );
    for (v, first) in [("v1", "1"), ("v2", "one")] {
        std::fs::write(
            wc2.join("libs").join(v).join("F.cs"),
            THEIRS.replace('1', first),
        )
        .unwrap();
    }
    point_to("v2");
    ci("bob");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = healthy();

    let msg = auto_skipped(&fx);
    assert!(msg.contains(F), "{msg}");
}
