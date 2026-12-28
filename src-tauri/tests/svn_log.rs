#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! `svn log` 拉取编排的测试。
//!
//! 这里的每一条都对应 2026-09-15 在临时 fixture 上实测出来的一个 svn 行为，
//! 而不是对 svn 应该怎样的猜测。实测编号见计划文件的 A / B / C 三组表。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::svn_init::{init_hybrid, InitRequest};
use app_lib::engine::svn_log;
use svn_fixtures::{
    file_url, svn_repo, svn_repo_baseline_rev_outside_whitelist, svn_repo_three_revisions,
    svn_repo_with_same_repo_nested_external, svn_repo_working_copy_far_behind, NestedExternal,
    SvnFixture,
};

/// 仓库根 URL（= Repository Root）。
fn repos_root(fx: &SvnFixture) -> String {
    file_url(&fx.repo())
}

fn init(fx: &SvnFixture) {
    init_hybrid(&InitRequest {
        repo_root: fx.wc_str(),
        whitelist: vec!["Code/".to_string()],
        extensions: vec![".cs".to_string()],
    })
    .unwrap();
}

#[test]
fn head_revision_reads_the_servers_latest() {
    let fx = svn_repo();
    let head = svn_log::head_revision(&fx.wc_str(), &repos_root(&fx)).unwrap();
    assert_eq!(head, 1, "fixture 只提交过一次");
}

#[test]
fn fetch_range_returns_entries_newest_first_for_a_descending_range() {
    // 实测 M3/M4：区间方向决定输出顺序。解析层不重排，所以这里验的是编排层
    // 原样把 svn 的顺序交出来。
    let fx = svn_repo_baseline_rev_outside_whitelist();
    let got = svn_log::fetch_range(&fx.wc_str(), &repos_root(&fx), 4, 1, 100).unwrap();
    let revs: Vec<u64> = got.iter().map(|e| e.revision).collect();
    assert_eq!(revs, vec![4, 3, 2, 1]);
}

#[test]
fn fetch_range_clamps_to_head_instead_of_failing() {
    // 实测 P4/P5：-r 的**任一端**越界，整条命令 exit 1 (E160006)。
    //
    // 增量拉取的自然写法就是「上次覆盖到 N，这次拉 N+1..HEAD」——没有新提交时
    // N+1 > HEAD，于是**每一次「没有新东西」都会变成一次错误**。
    // 把它判成「拉到 0 条」才是它真实的含义。
    let fx = svn_repo();
    let head = svn_log::head_revision(&fx.wc_str(), &repos_root(&fx)).unwrap();
    let got = svn_log::fetch_range(&fx.wc_str(), &repos_root(&fx), head + 5, head + 9, 100)
        .expect("整段都在 HEAD 之上不该报错");
    assert!(got.is_empty(), "应当返回空，实际 {got:?}");
}

#[test]
fn fetch_range_clamps_only_the_out_of_range_end() {
    // 半越界：from 在范围内、to 超出 HEAD。这是「拉到最新」最常见的写法，
    // 不能因为 to 越界就整段丢掉。
    let fx = svn_repo_baseline_rev_outside_whitelist();
    let got = svn_log::fetch_range(&fx.wc_str(), &repos_root(&fx), 3, 999, 100).unwrap();
    let revs: Vec<u64> = got.iter().map(|e| e.revision).collect();
    assert_eq!(revs, vec![3, 4], "3:999 被钳成 3:4，升序");
}

#[test]
fn fetch_range_never_passes_limit_zero_to_svn() {
    // 实测 P6：`--limit 0` → exit 1 (E200004)。而 limit 是调用方算出来的剩余
    // 配额，算到 0 是正常的（比如首屏 200 条已经拉满）。
    let fx = svn_repo();
    let got = svn_log::fetch_range(&fx.wc_str(), &repos_root(&fx), 1, 1, 0)
        .expect("limit=0 应当被判成「不用拉」，而不是送给 svn");
    assert!(got.is_empty());
}

#[test]
fn a_baseline_revision_that_never_touched_the_whitelist_is_invisible_there() {
    // 这条**不测我们的代码**，测的是 svn 本身的行为（实测 Q1）。
    // 它是 fetch_anchor 存在的全部理由，钉住它才能防止将来有人
    // 「优化」成直接打给白名单 URL。
    let fx = svn_repo_baseline_rev_outside_whitelist();
    let whitelist_url = format!("{}/Code", repos_root(&fx));
    let none = svn_log::fetch_range(&fx.wc_str(), &whitelist_url, 4, 4, 10).unwrap();
    assert!(
        none.is_empty(),
        "白名单 URL 上不该有 r4 —— 这正是孤儿 baseline 的成因，实际 {none:?}"
    );
}

#[test]
fn fetch_anchor_gets_it_from_the_repository_root() {
    // 实测 Q2：同一个 revision 打给 Repository Root 就拿得到。
    let fx = svn_repo_baseline_rev_outside_whitelist();
    let got = svn_log::fetch_anchor(&fx.wc_str(), &repos_root(&fx), 4).unwrap();
    let entry = got.expect("锚点必须打给 Repository Root 才拿得到");
    assert_eq!(entry.revision, 4);
    assert_eq!(entry.message, "r4 other only");
}

#[test]
fn fetch_anchor_returns_none_for_a_revision_above_head() {
    // 缓存里记着的 baseline 可能指向一个本仓库没有的 revision（换了远端、
    // 或者仓库被重建过）。这时要返回 None 让调用方跳过，不是整次拉取失败。
    let fx = svn_repo();
    let got = svn_log::fetch_anchor(&fx.wc_str(), &repos_root(&fx), 999).unwrap();
    assert!(got.is_none());
}

#[test]
fn log_targets_returns_one_url_per_working_copy() {
    // 实测 Q4：`svn log <url1> <url2>` 被拒（E205000），所以是每个 WC 一次调用、
    // 客户端合并。这条钉住「嵌套 external 各占一个 target」——漏掉它就会漏掉
    // 一整块工作副本的历史。
    let fx = svn_repo_with_same_repo_nested_external(NestedExternal::Clean);
    init(&fx);
    let targets = svn_log::log_targets(&fx.wc_str()).unwrap();
    assert!(
        targets.len() >= 2,
        "嵌套 external 是独立工作副本，必须各占一个 target，实际 {targets:?}"
    );
}

#[test]
fn log_targets_never_appends_the_peg_safe_suffix() {
    // 实测 R5：`svn log <URL> "Code@"` → E160013: File not found: path '/Code@'。
    //
    // 这与 `svn info` / `svn status` 的要求**正好相反**（那两个必须加 `@`），
    // 是本仓库第三处 peg 规则互相矛盾的地方。统一加后缀会让这里整个不可用。
    let fx = svn_repo();
    init(&fx);
    let targets = svn_log::log_targets(&fx.wc_str()).unwrap();
    assert!(!targets.is_empty());
    for t in &targets {
        assert!(!t.ends_with('@'), "log 的 target 不能带 peg 尾缀：{t}");
    }
}

#[test]
fn fetch_log_brings_back_the_newest_revisions_not_the_oldest() {
    // **独立 review 的阻断项，2026-09-16 实测确认。**
    //
    // `--limit` 是从**区间的起始方向**取的：
    //   `svn log -r 1:8 --limit 3` → r1,r2,r3  （最旧的三条）
    //   `svn log -r 8:1 --limit 3` → r8,r7,r6  （最新的三条）
    //
    // 增量拉取若用升序区间，在 revision 数超过一页的真实仓库上，首屏拿回来的
    // 就是**最古老**的那一页——而 `PAGE_SIZE` 的文档写的是「首屏最近 200 条」。
    // 后果不只是顺序难看：baseline 的 revision 在 HEAD 附近，不在那一页里，
    // 于是工作分支挂在一个没有链的孤零零锚点上。
    //
    // 这里用**小 limit** 复现，不需要造 200 个 revision。
    //
    // ⚠️ fixture 要选**白名单自己被碰过多次**的那个：
    // `svn_repo_baseline_rev_outside_whitelist` 的 `Code/` 只在 r1、r2 被动过
    // （r3/r4 动的是 `Other/`），`limit 2` 对它根本咬不合，测不出方向。
    // `svn_repo_three_revisions` 的 `Code/A.cs` 在 r1/r2/r3 都被改过。
    let fx = svn_repo_three_revisions(); // Code 的历史 = r1, r2, r3
    init(&fx);
    let got = svn_log::fetch_log(&fx.wc_str(), false, 2).unwrap();
    let revs: Vec<u64> = got.revs.iter().map(|e| e.rev).collect();
    assert!(
        revs.contains(&3) && revs.contains(&2),
        "首屏应当是**最新**的两条 r3/r2，实际 {revs:?}"
    );
    assert!(
        !revs.contains(&1),
        "r1 是最古老的那条，升序 + limit 才会把它取进来：{revs:?}"
    );
}

#[test]
fn fetch_log_paging_walks_towards_older_revisions() {
    let fx = svn_repo_three_revisions();
    init(&fx);
    let first = svn_log::fetch_log(&fx.wc_str(), false, 2).unwrap();

    let after = svn_log::fetch_log(&fx.wc_str(), true, 2).unwrap();
    let revs: Vec<u64> = after.revs.iter().map(|e| e.rev).collect();
    assert!(
        after.revs.len() > first.revs.len(),
        "往下翻应当带回更早的 revision，实际 {revs:?}"
    );
    assert!(revs.contains(&1), "翻到底应当能拿到 r1：{revs:?}");
}

#[test]
fn paging_does_not_skip_the_gap_between_the_first_page_and_an_old_anchor() {
    // **独立 review 的第二条阻断项，2026-09-16 复现确认。**
    //
    // 形态（`svn_repo_working_copy_far_behind`）：工作副本停在 r1，服务器到 r9。
    //
    // ```text
    // 首屏 limit=2  → 目标覆盖 [8,9]
    // 孤儿锚点      → 基线 r1 单点补拉进来
    // 序列          → [9, 8, 1]        ← 中间 r2..r7 是**空的**
    // ```
    //
    // 旧写法拿「序列里最旧的 revision」当翻页游标，于是从 r1 往下翻 ——
    // `from = 0`，一条命令都不发，还把「到底了」点亮。
    // **r2..r7 从此永远拿不到**，界面上只表现为图里少了几个节点。
    //
    // 正确的游标是每个 target 自己**连续覆盖区间**的下界，锚点不参与。
    let fx = svn_repo_working_copy_far_behind();
    init(&fx);

    let first = svn_log::fetch_log(&fx.wc_str(), false, 2).unwrap();
    let revs: Vec<u64> = first.revs.iter().map(|e| e.rev).collect();
    assert!(
        revs.contains(&9) && revs.contains(&8),
        "前提：首屏是最新的两条，实际 {revs:?}"
    );
    assert!(
        revs.contains(&1),
        "前提：基线 r1 靠锚点进了序列，中间是空的，实际 {revs:?}"
    );
    assert!(!first.complete, "中间还差一大段，不能说「到底了」");

    // 一路翻到底，每次一页
    let mut page = first;
    for _ in 0..10 {
        if page.complete {
            break;
        }
        page = svn_log::fetch_log(&fx.wc_str(), true, 2).unwrap();
    }

    let got: Vec<u64> = page.revs.iter().map(|e| e.rev).collect();
    assert!(page.complete, "翻完之后必须报「到底了」，实际 {got:?}");
    for r in 1..=9u64 {
        assert!(got.contains(&r), "r{r} 被跳过了：{got:?}");
    }
}

#[test]
fn fetch_log_is_a_no_op_once_everything_is_cached() {
    // 「没有新东西」时不该反复重查同一段区间。
    let fx = svn_repo_baseline_rev_outside_whitelist();
    init(&fx);
    let first = svn_log::fetch_log(&fx.wc_str(), false, 200).unwrap();
    let second = svn_log::fetch_log(&fx.wc_str(), false, 200).unwrap();
    assert_eq!(first.revs, second.revs);
}

#[test]
fn a_fully_fetched_history_reports_complete_on_the_first_page() {
    // 一页就装得下的仓库，「加载更多」必须一开始就是灰的——按钮亮着而点了
    // 没反应，用户只会以为程序坏了。
    let fx = svn_repo_three_revisions();
    init(&fx);
    let got = svn_log::fetch_log(&fx.wc_str(), false, 200).unwrap();
    assert!(got.complete, "r1..r3 一页拉完了，实际 {got:?}");
}

#[test]
fn read_log_reports_the_same_completeness_as_the_fetch_that_filled_the_cache() {
    // 打开仓库时先用缓存把图画出来，那一刻按钮的状态也得对。
    // 只有 `fetch_log` 会算 complete 的话，重开仓库按钮就会重新亮起来。
    let fx = svn_repo_three_revisions();
    init(&fx);
    let fetched = svn_log::fetch_log(&fx.wc_str(), false, 200).unwrap();
    let cached = svn_log::read_log(&fx.wc_str()).unwrap();
    assert_eq!(cached.revs, fetched.revs);
    assert_eq!(cached.complete, fetched.complete);
}

#[test]
fn a_partially_fetched_history_is_not_reported_complete_from_the_cache() {
    let fx = svn_repo_working_copy_far_behind();
    init(&fx);
    svn_log::fetch_log(&fx.wc_str(), false, 2).unwrap();
    let cached = svn_log::read_log(&fx.wc_str()).unwrap();
    assert!(!cached.complete, "缓存里只有顶上两条，实际 {cached:?}");
}

#[test]
fn log_targets_dedupes_working_copies_that_share_a_url() {
    let fx = svn_repo();
    init(&fx);
    let targets = svn_log::log_targets(&fx.wc_str()).unwrap();
    let mut sorted = targets.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), targets.len(), "有重复 target：{targets:?}");
}

#[test]
fn asking_who_changed_a_file_gives_up_on_a_silent_server() {
    // 服务器接了连接却不应答：跟进要在时限内放弃，不能一直卡着
    let fx = svn_repo_three_revisions();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("svn://{}/Code/A.cs", l.local_addr().unwrap());
    let started = std::time::Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    let wc = fx.wc_str();
    std::thread::spawn(move || {
        let _ = tx.send(svn_log::changed_only_by_others(
            &wc,
            &url,
            (1, b""),
            2,
            "me",
        ));
    });
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(40))
        .expect("应当在时限内放弃");
    assert_eq!(
        got.unwrap_err().code,
        "svn_timeout",
        "{:?}",
        started.elapsed()
    );
}
