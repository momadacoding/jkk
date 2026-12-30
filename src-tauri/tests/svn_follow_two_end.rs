#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 跟进冲突时的两端判定（档 1，设计 `2026-12-14-follow-two-end-design.md`）。
//!
//! 每个用例都**没有任何线索**：钩子没注册（不读事件），「我的 SVN 用户名」设成别人（作者规则认不出），
//! 也没有晚于提交的失焦快照。F2 ① 因此什么都不换，逐个重放时中间版本冲突。fixture 与
//! `svn_follow_hooks.rs` 相同：wc1 是「你」，wc2 是同事，「TortoiseSVN 提交」就是在 wc1 里
//! `svn commit` 一个文件。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_config::{read_config, write_config};
use app_lib::engine::svn_follow::fault;
use app_lib::engine::svn_follow::{
    follow, follow_auto, manual_follow, AutoFollowOutcome, FollowOutcome, FollowReport,
};
use app_lib::engine::svn_follow_mark::write_mark;
use app_lib::engine::svn_sync_in::SyncInOutcome;
use app_lib::engine::tsvn_hooks::HookHealth;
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
/// 不带钩子事件的 TortoiseSVN 提交。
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
fn svn_revert(fx: &SvnFixture, rel: &str) {
    svn_cmd(&fx.wc(), &["revert", "--non-interactive", "--", rel]);
}

/// 没有线索：钩子没注册，作者规则认不出（「我」是别人）。
fn no_clue(fx: &SvnFixture) -> fault::Armed {
    let mut cfg = read_config(&fx.wc_str()).unwrap();
    cfg.svn_user = Some("somebody-else".to_string());
    write_config(&fx.wc_str(), &cfg).unwrap();
    fault::pretend_hook_health(HookHealth::NotRegistered)
}

fn done(fx: &SvnFixture) -> FollowReport {
    match follow(&fx.wc_str(), "op1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message)) {
        FollowOutcome::Done { report } => *report,
        other => panic!("应当 Done：{other:?}"),
    }
}

fn conflict_files(fx: &SvnFixture) -> Vec<String> {
    match follow(&fx.wc_str(), "op1").unwrap_or_else(|e| panic!("{}: {}", e.code, e.message)) {
        FollowOutcome::NeedsManual { files, .. } => files,
        other => panic!("应当 NeedsManual：{other:?}"),
    }
}

/// 把 `rel` 铺成 8 行并收进基线：commit 与 SVN 改不同的行，结果才分得开。
fn seed_lines(fx: &SvnFixture, rel: &str) {
    write(fx, rel, "1\n2\n3\n4\n5\n6\n7\n8\n");
    tortoise_commit(fx, rel);
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
    done(fx);
}

/// S1 的本地部分：两个提交（第 8 行先改成中间版 mid，再改成最终版：第 1、8 行 final），
/// 最终版原样用 TortoiseSVN 提交；分支上还有别的本地工作（B），分支顶端因此不等于 SVN，
/// 走不了「已全部提交」捷径。返回两个提交。
fn squashed_into_one_tortoise_commit(fx: &SvnFixture) -> (String, String) {
    seed_lines(fx, A);
    write(fx, A, "1\n2\n3\n4\n5\n6\n7\nmid\n");
    let c1 = commit_all(fx, "中间版本");
    write(fx, A, "final\n2\n3\n4\n5\n6\n7\nfinal\n");
    let c2 = commit_all(fx, "最终版");
    write(fx, B, "b-local\n");
    commit_all(fx, "别的本地工作");
    tortoise_commit(fx, A);
    (c1, c2)
}

// ---- 档 1：自动跟进 ----

#[test]
fn s1_tip_equal_to_svn_is_followed_without_any_clue() {
    let fx = hybrid_with_colleague();
    let (c1, c2) = squashed_into_one_tortoise_commit(&fx);
    let _h = no_clue(&fx);

    let rep = done(&fx);

    assert_eq!(rep.two_end, vec![A.to_string()]);
    assert_eq!(rep.dropped, vec![c1, c2]);
    assert_eq!(
        show(&fx, "HEAD:Code/A.cs"),
        "final\n2\n3\n4\n5\n6\n7\nfinal"
    );
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b-local");
    assert_eq!(oid(&fx, "HEAD^"), oid(&fx, "svn/base"));
}

#[test]
fn s5_colleague_change_elsewhere_in_the_file_still_follows() {
    // 11-28 之后几次跟进的形状：同事随后在同一文件别处（第 4 行）改了一行，分支顶端 ≠ SVN
    let fx = hybrid_with_colleague();
    let (c1, c2) = squashed_into_one_tortoise_commit(&fx);
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    let rep = done(&fx);

    assert_eq!(rep.two_end, vec![A.to_string()]);
    assert_eq!(rep.dropped, vec![c1, c2]);
    assert_eq!(
        show(&fx, "HEAD:Code/A.cs"),
        "final\n2\n3\nsvn\n5\n6\n7\nfinal"
    );
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b-local");
}

#[test]
fn s5_is_followed_automatically() {
    let fx = hybrid_with_colleague();
    squashed_into_one_tortoise_commit(&fx);
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    match follow_auto(&fx.wc_str(), "auto1").unwrap() {
        AutoFollowOutcome::Done { report } => assert_eq!(report.two_end, vec![A.to_string()]),
        other => panic!("应当自动跟进完成：{other:?}"),
    }
    assert_eq!(
        show(&fx, "HEAD:Code/A.cs"),
        "final\n2\n3\nsvn\n5\n6\n7\nfinal"
    );
}

#[test]
fn a_path_refused_by_the_clues_but_recognised_here_is_not_reported_as_unsure() {
    // 有失焦快照与作者作线索，但中间版带着一行 SVN 上没有的 debug，F2 ① 核对不通过；第 8 行
    // 重放冲突后，这里认出来换掉了。
    // 报告只能说「换了」，不能同时又说「没换」。中间版的提交还改了 B，不会被丢弃
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\ndebug\n3\n4\n5\n6\n7\nmid\n");
    write(&fx, B, "b-local\n");
    let c1 = commit_all(&fx, "中间版本");
    write(&fx, A, "final\n2\n3\n4\n5\n6\n7\nfinal\n");
    commit_all(&fx, "最终版");
    write_mark(&fx.wc_str()).unwrap();
    tortoise_commit(&fx, A);
    fx.colleague_commits(A, "final\n2\n3\n4\nsvn\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let author = Command::new("svn")
        .current_dir(fx.wc())
        .args(["info", "--show-item", "last-changed-author", "--", A])
        .output()
        .unwrap();
    let mut cfg = read_config(&fx.wc_str()).unwrap();
    cfg.svn_user = Some(String::from_utf8_lossy(&author.stdout).trim().to_string());
    write_config(&fx.wc_str(), &cfg).unwrap();
    let _h = fault::pretend_hook_health(HookHealth::NotRegistered);

    let rep = done(&fx);

    assert_eq!(rep.two_end, vec![A.to_string()]);
    assert!(!rep.dropped.contains(&c1), "{:?}", rep.dropped);
    assert!(
        rep.rewritten.contains(&(c1, vec![A.to_string()])),
        "{:?}",
        rep.rewritten
    );
    assert!(rep.not_rewritten.is_empty(), "{:?}", rep.not_rewritten);
}

#[test]
fn a_binary_file_equal_at_the_tip_and_in_svn_follows() {
    // 二进制合不了：只认「分支顶端的条目 == SVN 的条目」
    let fx = hybrid_with_colleague();
    let bin = "Code/Bin.cs";
    let blob = |tag: u8| vec![0u8, tag, 0, 1, 2, 3];
    std::fs::write(fx.wc().join(bin), blob(1)).unwrap();
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", bin]);
    tortoise_commit(&fx, bin);
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    {
        let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
        done(&fx);
    }
    std::fs::write(fx.wc().join(bin), blob(2)).unwrap();
    commit_all(&fx, "中间版本");
    std::fs::write(fx.wc().join(bin), blob(3)).unwrap();
    commit_all(&fx, "最终版");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    tortoise_commit(&fx, bin);
    let _h = no_clue(&fx);

    let rep = done(&fx);

    assert_eq!(rep.two_end, vec![bin.to_string()]);
    assert_eq!(rep.dropped.len(), 2, "{:?}", rep.dropped);
}

#[test]
fn another_branch_with_the_same_shape_is_moved_too() {
    // 档 1 按每条分支自己的基线与顶端算：当前分支之外的分支同样接上
    let fx = hybrid_with_colleague();
    squashed_into_one_tortoise_commit(&fx);
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    // 当前分支换到一条只有别的工作的分支上，S5 那条留在 feat
    let cur = git(&fx, &["branch", "--show-current"]);
    git(&fx, &["branch", "-m", &cur, "feat"]);
    // 临时 fixture 仓库：磁盘上的 A 是 SVN 的版本，与 feat 不同，checkout 要 -f
    git(&fx, &["checkout", "-f", "-q", "-b", "cur", "feat~3"]);
    // checkout 把 A 写回了旧内容；磁盘取 SVN 的版本，和现场「磁盘总是 SVN」一致
    svn_revert(&fx, A);
    write(&fx, "Code/C.cs", "c-local\n");
    git(&fx, &["add", "--", "Code/C.cs"]);
    git(&fx, &["commit", "-qm", "当前分支的工作"]);
    let _h = no_clue(&fx);

    let rep = done(&fx);

    assert_eq!(
        rep.moved_branches,
        vec!["feat".to_string()],
        "{:?}",
        rep.behind_branches
    );
    assert_eq!(
        show(&fx, "feat:Code/A.cs"),
        "final\n2\n3\nsvn\n5\n6\n7\nfinal"
    );
    assert_eq!(show(&fx, "feat:Code/B.cs"), "b-local");
}

// ---- 不是档 1：照旧冲突 ----

#[test]
fn s2_an_uncommitted_line_in_the_final_version_keeps_the_conflict() {
    // 最终版还多改了第 7 行，TortoiseSVN 提交时临时撤掉了：两端合并干净但结果 ≠ SVN（档 2）
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nmid\n");
    commit_all(&fx, "中间版本");
    write(&fx, A, "final\n2\n3\n4\n5\n6\nmine\nfinal\n");
    commit_all(&fx, "最终版");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    write(&fx, A, "final\n2\n3\n4\n5\n6\n7\nfinal\n");
    tortoise_commit(&fx, A);
    write(&fx, A, "final\n2\n3\n4\n5\n6\nmine\nfinal\n");
    let _h = no_clue(&fx);

    assert_eq!(conflict_files(&fx), vec![A.to_string()]);
    assert_eq!(
        show(&fx, "HEAD:Code/A.cs"),
        "final\n2\n3\n4\n5\n6\nmine\nfinal"
    );
}

#[test]
fn s6_a_revert_next_to_a_colleague_change_is_caught_by_the_guard() {
    // 第 5 行改成 x 交上 SVN，之后在 git 里改回（没交）；同事改了紧挨着的第 6 行。
    // 两端合并 = SVN（撤回被吞），守卫看到第 5 行被分支改过：照旧冲突
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\nx\n6\n7\n8\n");
    commit_all(&fx, "改第 5 行");
    tortoise_commit(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "改回第 5 行");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    svn_revert(&fx, A);
    fx.colleague_commits(A, "1\n2\n3\n4\nx\nsvn\n7\n8\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    assert_eq!(conflict_files(&fx), vec![A.to_string()]);
}

#[test]
fn s7_a_deleted_line_next_to_a_colleague_change_is_caught_by_the_guard() {
    // 第 5 行后加了 X 交上 SVN，之后在 git 里删掉（没交）；同事改了紧挨着的第 6 行。
    // 删掉的那一行在分支顶端已经不存在，blame 看不到；守卫靠行间隙的标记拦下
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\nX\n6\n7\n8\n");
    commit_all(&fx, "加 X");
    tortoise_commit(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "删 X");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    svn_revert(&fx, A);
    fx.colleague_commits(A, "1\n2\n3\n4\n5\nX\nsvn\n7\n8\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    assert_eq!(conflict_files(&fx), vec![A.to_string()]);
}

#[test]
fn a_deleted_line_inside_a_colleague_change_of_both_neighbours_is_caught() {
    // 独立 review 高危：第 3、4 行之间加了 X 交上 SVN，之后在 git 里删掉（没交）；同事把第 3、4 行都改了。
    // SVN 版本与分支顶端的差异是一整块（第 3–4 行），删掉 X 留下的间隙在块中间。守卫只看块两头时放行，
    // 跟进悄悄把 X 带回分支
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\nX\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "加 X");
    tortoise_commit(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "删 X");
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    svn_revert(&fx, A);
    fx.colleague_commits(A, "1\n2\n3s\nX\n4s\n5\n6\n7\n8\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    assert_eq!(conflict_files(&fx), vec![A.to_string()]);
}

#[test]
fn a_second_file_is_recognised_in_a_later_round_after_a_clean_prefix() {
    // 独立 review：memo 清理要从第一个被换的提交起（前面干净的那段留着），换完重放又在另一个文件上冲突时
    // 再判一轮。分支：先是别的工作（干净、进 memo），再是 A 的中间版与最终版，再是 C 的中间版与最终版
    let c = "Code/C.cs";
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    std::fs::write(fx.wc().join(c), "1\n2\n3\n4\n5\n6\n7\n8\n").unwrap();
    svn_cmd(&fx.wc(), &["add", "--non-interactive", "--", c]);
    tortoise_commit(&fx, c);
    {
        let _h = fault::pretend_hook_health(HookHealth::NotRegistered);
        done(&fx);
    }
    write(&fx, B, "b-local\n");
    let local = commit_all(&fx, "别的本地工作");
    for f in [A, c] {
        write(&fx, f, "1\n2\n3\n4\n5\n6\n7\nmid\n");
        commit_all(&fx, "中间版本");
        write(&fx, f, "final\n2\n3\n4\n5\n6\n7\nfinal\n");
        commit_all(&fx, "最终版");
        tortoise_commit(&fx, f);
        fx.colleague_commits(f, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
        svn_update(&fx, f);
    }
    let _h = no_clue(&fx);

    let rep = done(&fx);

    assert_eq!(rep.two_end, vec![A.to_string(), c.to_string()]);
    assert_eq!(rep.dropped.len(), 4, "{:?}", rep.dropped);
    assert!(!rep.dropped.contains(&local));
    assert_eq!(oid(&fx, "HEAD^"), oid(&fx, "svn/base"));
    assert_eq!(show(&fx, "HEAD:Code/B.cs"), "b-local");
    for f in [A, c] {
        assert_eq!(
            show(&fx, &format!("HEAD:{f}")),
            "final\n2\n3\nsvn\n5\n6\n7\nfinal"
        );
    }
}

#[test]
fn manual_follow_stops_on_the_same_file_as_the_conflict_box() {
    // review 第 1 条：A 是档 1，后面 B 与同事真冲突。对象层换掉 A、在 B 上冲突，冲突框只列 B；
    // 手动跟进的 rebase 也要换掉 A，停在 B 上，不能先在 A 上停住
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    seed_lines(&fx, B);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\nmid\n");
    commit_all(&fx, "中间版本");
    write(&fx, A, "final\n2\n3\n4\n5\n6\n7\nfinal\n");
    commit_all(&fx, "最终版");
    tortoise_commit(&fx, A);
    write(&fx, B, "mine\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "改 B");
    svn_revert(&fx, B);
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    fx.colleague_commits(B, "svn\n2\n3\n4\n5\n6\n7\n8\n");
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);
    let _h = no_clue(&fx);

    assert_eq!(conflict_files(&fx), vec![B.to_string()]);
    match manual_follow(&fx.wc_str(), "mf1").unwrap() {
        SyncInOutcome::RebaseConflict { files } => assert_eq!(files, vec![B.to_string()]),
        other => panic!("手动跟进的 rebase 应当停在 B：{other:?}"),
    }
}

#[test]
fn a_commit_shared_with_another_branch_keeps_the_conflict() {
    // 另一条分支从中间版本分出去：重放结果按 commit 跨分支共享，「净改动已在 SVN 上」只对当前分支成立
    let fx = hybrid_with_colleague();
    let (c1, _) = squashed_into_one_tortoise_commit(&fx);
    git(&fx, &["branch", "side", &c1]);
    fx.colleague_commits(A, "final\n2\n3\nsvn\n5\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    assert_eq!(conflict_files(&fx), vec![A.to_string()]);
}

#[test]
fn a_local_only_commit_on_the_file_keeps_the_conflict() {
    // Local-Only 补丁（第 2 行 patch）跟着最终版一起交上了 SVN。两端合并 = SVN、守卫也过，
    // 但「补丁被带上服务器」要由 F3 报出来、人来判断，不能当成「净改动已在 SVN 上」悄悄收掉
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\npatch\n3\n4\n5\n6\n7\n8\n");
    git(&fx, &["add", "-A"]);
    git(&fx, &["commit", "-qm", "补丁\n\nLocal-Only: true"]);
    write(&fx, A, "1\npatch\n3\n4\n5\n6\n7\nmid\n");
    commit_all(&fx, "中间版本");
    write(&fx, A, "1\npatch\n3\n4\n5\n6\n7\nfinal\n");
    commit_all(&fx, "最终版");
    tortoise_commit(&fx, A);
    fx.colleague_commits(A, "1\npatch\n3\n4\nsvn\n6\n7\nfinal\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    match follow(&fx.wc_str(), "op1").unwrap() {
        FollowOutcome::NeedsManual { files, leaks, .. } => {
            assert_eq!(files, vec![A.to_string()]);
            assert_eq!(leaks.len(), 1, "{leaks:?}");
        }
        other => panic!("应当 NeedsManual：{other:?}"),
    }
}

#[test]
fn a_clean_replay_is_left_alone() {
    // S3：撤回之后同事改的是不挨着的第 8 行，逐个重放不冲突、撤回保住。不做两端判定
    let fx = hybrid_with_colleague();
    seed_lines(&fx, A);
    write(&fx, A, "1\n2\n3\n4\nx\n6\n7\n8\n");
    commit_all(&fx, "改第 5 行");
    tortoise_commit(&fx, A);
    write(&fx, A, "1\n2\n3\n4\n5\n6\n7\n8\n");
    commit_all(&fx, "改回第 5 行");
    // 分支上还有别的工作：否则 A 的净改动为空，「已全部提交」捷径直接取 SVN 版本，走不到重放
    write(&fx, B, "b-local\n");
    commit_all(&fx, "别的本地工作");
    svn_revert(&fx, A);
    fx.colleague_commits(A, "1\n2\n3\n4\nx\n6\n7\nsvn\n");
    svn_update(&fx, A);
    let _h = no_clue(&fx);

    let rep = done(&fx);

    assert!(rep.two_end.is_empty(), "{:?}", rep.two_end);
    assert_eq!(show(&fx, "HEAD:Code/A.cs"), "1\n2\n3\n4\n5\n6\n7\nsvn");
}
