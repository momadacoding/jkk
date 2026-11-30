#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! svn CLI 封装的测试。
//!
//! 这些测试需要 `svn` 在 PATH 上（spec §17）。本仓库没有 CI，所有验证都在开发机
//! 本地跑，而开发机装了 SlikSvn 1.14.2。**故意不做「没装就 skip」**——静默跳过
//! 等于把「没测」显示成绿色，正是 `AGENTS.md` §13 rubric #9 说的虚假信心。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::svn_cli::{
    bypass_scan_cache, chunk_targets, cmdline_estimate, forget_node_scans,
    path_dirs_from_reg_output, prefetch_scan, probe_svn, run_ahead, run_ahead_lanes, run_svn,
    run_svn_code, run_svn_targets, with_global, with_scan_cache, SvnAvailability,
};
use svn_fixtures::{svn_cmd, svn_repo};

#[test]
fn probe_reports_the_installed_version() {
    match probe_svn() {
        SvnAvailability::Available { version } => {
            assert!(
                version.chars().next().is_some_and(|c| c.is_ascii_digit()),
                "版本号应当以数字开头，实际是 {version:?}"
            );
        }
        other => panic!("开发机应当装了 svn，实际探测结果是 {other:?}"),
    }
}

#[test]
fn with_global_actually_prepends_non_interactive() {
    // 2026-09-13 独立 review：原来只有下面那条「各子命令都不因它失败」的测试，
    // 名字却叫 "injects"。把 with_global 改成原样返回参数，那条**照样全绿**
    // ——它证明的是「svn 接受这个参数」，不是「我们真的加了」。
    //
    // GUI 应用没有终端，svn 一旦要提示输入凭据就会永久挂在那里、占住 Tauri 的
    // 线程池（与 git_cli 的 GIT_TERMINAL_PROMPT=0 同源）。漏掉注入不会有任何
    // 编译期或运行期信号，只会在某个需要认证的仓库上表现为「点了没反应」。
    assert_eq!(
        with_global(&["status", "--xml"]),
        vec!["--non-interactive", "status", "--xml"],
        "全局选项必须排在子命令**之前**"
    );
    // 空参数表也要注入，否则 `svn` 裸跑时仍可能进交互
    assert_eq!(with_global(&[]), vec!["--non-interactive"]);
}

#[test]
fn every_subcommand_accepts_the_injected_global_option() {
    // --non-interactive 是**全局选项**，所有子命令都接受（2026-09-13 实测）。
    // 这条断言挡的是「把它错当成某个子命令专属参数」——那会让另一些子命令
    // 以 exit 1 失败，而失败点会远在仓库识别那一步。
    //
    // 名字说的是 every subcommand，就真的逐个跑一遍：只测 info 一个的话，
    // 名字比覆盖范围大，属 rubric #9 那类虚假信心。
    //
    // 「真的注入了」由上面那条负责——本条只管「注入之后不会把别的子命令搞挂」。
    let fx = svn_repo();
    let wc = fx.wc_str();
    for args in [
        vec!["info", "--xml"],
        vec!["status", "--xml"],
        vec!["log", "--xml", "-l", "1"],
        vec!["diff"],
    ] {
        let out = run_svn_code(&wc, &args).unwrap();
        assert!(
            !out.stderr.contains("doesn't accept option"),
            "svn {args:?} 因参数不被接受而失败，stderr：{}",
            out.stderr
        );
    }
}

#[test]
fn run_svn_wraps_stderr_into_a_git_error() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().to_str().unwrap();
    let err = run_svn(path, &["info"]).expect_err("非工作副本上 svn info 应当失败");
    assert_eq!(err.code, "svn_cli");
    assert!(
        !err.message.trim().is_empty(),
        "错误信息不能是空的——前端只有这一条线索"
    );
}

#[test]
fn info_must_not_receive_ignore_externals() {
    // spec §4.4 / G1：svn info 拒绝这个参数。这条测试把那个实测事实钉住，
    // 免得有人「为了统一」把它加回去——加回去会让仓库识别整条路径 exit 1。
    //
    // ⚠️ **必须在真实工作副本上跑，且必须断言失败的原因。**
    // 初版在一个空 TempDir（非工作副本）上只断言 `code != 0`，那是假绿：
    // 那种目录下**不带**该参数的 `svn info` 同样退出 1（`E155007: is not a
    // working copy`）。就算哪天 svn 开始接受这个参数，那条断言照样通过，
    // 而 G1 那张子命令表已经失效了（`AGENTS.md` §13 rubric #9）。
    let fx = svn_repo();
    let wc = fx.wc_str();

    // 对照组：同一个目录、同一个子命令，不带该参数必须**成功**。
    // 没有这一半，下面那半证明不了任何事。
    let ok = run_svn_code(&wc, &["info", "--xml"]).unwrap();
    assert_eq!(ok.code, 0, "真实工作副本上 svn info 应当成功");

    let bad = run_svn_code(&wc, &["info", "--xml", "--ignore-externals"]).unwrap();
    assert_ne!(bad.code, 0, "svn info 带 --ignore-externals 必须非零退出");
    assert!(
        bad.stderr.contains("doesn't accept option"),
        "失败原因必须是「子命令不接受该选项」，实际 stderr：{}",
        bad.stderr
    );
}

#[test]
fn status_and_update_do_accept_ignore_externals() {
    // G1 那张表的另一半：status 接受它。只测「info 拒绝」证明不了这是一张
    // **按子命令区分**的表——也可能是「svn 根本不认识这个参数」。
    let fx = svn_repo();
    let out = run_svn_code(&fx.wc_str(), &["status", "--xml", "--ignore-externals"]).unwrap();
    assert_eq!(
        out.code, 0,
        "svn status 应当接受该参数，stderr：{}",
        out.stderr
    );
}

#[test]
fn run_svn_code_hands_the_exit_code_and_stderr_to_the_caller() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().to_str().unwrap();
    // 不是工作副本 → 非零退出，但 run_svn_code 本身不算失败
    let out = run_svn_code(path, &["info"]).unwrap();
    assert_ne!(out.code, 0);
    // stderr 必须给到调用方：svn 的退出码基本只有 0/1，光看它分不出任何
    // 两种失败——这正是 git_cli::run_git_code 那个形状不能照抄的原因。
    assert!(
        !out.stderr.is_empty(),
        "run_svn_code 必须把 stderr 交给调用方，否则它比 run_svn 提供的信息还少"
    );
}

#[test]
fn reg_output_parsing_keeps_the_first_path_entry() {
    // 这是 2026-09-13 review 抓到的真缺陷：整段 stdout 按 `;` 切时，**第一个
    // chunk 是「注册表键名 + 换行 + `Path REG_EXPAND_SZ ` + 第一个目录」**，
    // trim() 去不掉中间的换行与键名，于是 PATH 的**第一个条目被静默吞掉**。
    //
    // 安装器把自己 prepend 到 PATH 是常见做法；SVN 恰好排第一时，probe_svn()
    // 会报 NotInstalled 并引导「去安装」，而这个函数存在的唯一理由就是要在这种
    // 情况下说「重启应用」——两种引导正好相反。
    //
    // 下面这段是真实 `reg query` 输出的形态（含前导空行与 CRLF）。
    let raw = "\r\nHKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment\r\n    Path    REG_EXPAND_SZ    C:\\Program Files\\SlikSvn\\bin;C:\\Windows;C:\\Windows\\system32\r\n\r\n";
    let dirs = path_dirs_from_reg_output(raw);
    assert_eq!(
        dirs,
        vec![
            "C:\\Program Files\\SlikSvn\\bin".to_string(),
            "C:\\Windows".to_string(),
            "C:\\Windows\\system32".to_string(),
        ],
        "第一个条目不能被吞掉"
    );
}

// —— 跟进准备阶段的只读扫描缓存（性能 P2）——

fn node_scan(wc: &str) -> String {
    run_svn(wc, &["status", "-v", "--xml", "--", "Code@"]).unwrap()
}

/// 扫描范围的代次（计划 2026-11-22 T3）：跟着 [`with_scan_cache`] 走的进程内缓存（wc.db floor
/// 形状）凭它判断「还是不是同一次快照」。范围外、临时不用缓存时为 `None`；嵌套不换代；新的范围、
/// `forget_node_scans`（R3c 要读最新的）都换代。
#[test]
fn the_scan_scope_generation_follows_the_scan_cache() {
    use app_lib::engine::svn_cli::scan_scope_generation;
    assert_eq!(scan_scope_generation(), None, "范围外没有代次");
    let first = with_scan_cache(|| {
        let g = scan_scope_generation().expect("范围内有代次");
        assert_eq!(
            with_scan_cache(scan_scope_generation),
            Some(g),
            "嵌套沿用外层"
        );
        assert_eq!(
            bypass_scan_cache(scan_scope_generation),
            None,
            "临时不用缓存"
        );
        assert_eq!(
            scan_scope_generation(),
            Some(g),
            "bypass 结束后回到原来的代次"
        );
        forget_node_scans();
        let after = scan_scope_generation().unwrap();
        assert_ne!(after, g, "忘掉节点扫描之后换代");
        after
    });
    assert_eq!(scan_scope_generation(), None);
    let second = with_scan_cache(scan_scope_generation).unwrap();
    assert_ne!(second, first, "新的范围是新的代次");
}

#[test]
fn a_scan_cache_serves_the_same_status_until_node_scans_are_forgotten() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    with_scan_cache(|| {
        let first = node_scan(&wc);
        std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
        assert_eq!(node_scan(&wc), first, "缓存范围内同一条扫描只跑一次");
        forget_node_scans();
        assert_ne!(
            node_scan(&wc),
            first,
            "忘掉之后必须重新读：R3c 靠它发现录制期间的变化"
        );
    });
}

#[test]
fn a_bypassed_scan_reads_fresh_and_leaves_the_cache_in_place() {
    // svn_base_blobs 写缓存前的复核靠它：在缓存里重读等于没查（独立 review 2026-11-14）
    let fx = svn_repo();
    let wc = fx.wc_str();
    with_scan_cache(|| {
        let first = node_scan(&wc);
        std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
        let fresh = bypass_scan_cache(|| node_scan(&wc));
        assert_ne!(fresh, first, "绕过缓存必须读到最新的");
        assert_eq!(
            node_scan(&wc),
            first,
            "绕过之后原来的缓存还在，也没记进新结果"
        );
    });
}

#[test]
fn outside_a_scan_cache_every_status_is_fresh() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    let first = node_scan(&wc);
    std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
    assert_ne!(node_scan(&wc), first);
}

#[test]
fn a_scan_cache_does_not_outlive_its_scope() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    let inside = with_scan_cache(|| node_scan(&wc));
    std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
    assert_ne!(node_scan(&wc), inside, "范围结束后不能再拿旧结果");
}

// —— 后台预跑的扫描（日志 2026-11-14-follow-latency-decisions 的 T3）——

const NODE_SCAN: &[&str] = &["status", "-v", "--xml", "--"];

fn code_target() -> Vec<String> {
    vec!["Code@".to_string()]
}

#[test]
fn an_adopted_prefetch_serves_the_later_identical_scan() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    with_scan_cache(|| {
        let ahead = prefetch_scan(&wc, NODE_SCAN, &code_target()).expect("范围内应当起预跑");
        ahead.adopt();
        // 预跑已经结束。这之后的改动，同一条扫描不该看得见：它拿到的是预跑的输出
        std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
        let served = run_svn_targets(&wc, NODE_SCAN, &code_target()).unwrap();
        assert_eq!(served.len(), 1);
        assert!(
            !served[0].contains(r#"item="modified""#),
            "应当是预跑时读到的输出，不该重新起进程：{}",
            served[0]
        );
        let fresh = bypass_scan_cache(|| run_svn_targets(&wc, NODE_SCAN, &code_target())).unwrap();
        assert!(
            fresh[0].contains(r#"item="modified""#),
            "对照：真的重读时看得见这次改动"
        );
    });
}

#[test]
fn prefetch_is_a_no_op_outside_a_scan_cache_or_when_there_is_nothing_to_save() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    assert!(
        prefetch_scan(&wc, NODE_SCAN, &code_target()).is_none(),
        "不在范围内：结果没地方放，不该起线程"
    );
    with_scan_cache(|| {
        assert!(
            prefetch_scan(&wc, NODE_SCAN, &[]).is_none(),
            "没有 target：run_svn_targets 这时一个进程都不起"
        );
        assert!(
            prefetch_scan(&wc, &["log", "--xml", "--"], &code_target()).is_none(),
            "不是可以缓存的只读扫描"
        );
        run_svn_targets(&wc, NODE_SCAN, &code_target()).unwrap();
        assert!(
            prefetch_scan(&wc, NODE_SCAN, &code_target()).is_none(),
            "已经在缓存里：没有可省的"
        );
    });
}

#[test]
fn a_failed_prefetch_caches_nothing_and_the_real_call_reports_the_error() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    let missing = vec!["NoSuchDir@".to_string()];
    with_scan_cache(|| {
        let ahead = prefetch_scan(&wc, &["info", "--xml", "--"], &missing).expect("应当起预跑");
        ahead.adopt();
        let err = run_svn_targets(&wc, &["info", "--xml", "--"], &missing)
            .expect_err("预跑失败时不能留下一份「成功」的缓存");
        assert_eq!(err.code, "svn_cli");
    });
}

#[test]
fn a_prefetch_that_is_never_adopted_caches_nothing() {
    // 调用方中途报错返回时 ScanAhead 直接被 drop：等后台跑完，但结果不进缓存
    let fx = svn_repo();
    let wc = fx.wc_str();
    with_scan_cache(|| {
        drop(prefetch_scan(&wc, NODE_SCAN, &code_target()).expect("应当起预跑"));
        std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
        let later = run_svn_targets(&wc, NODE_SCAN, &code_target()).unwrap();
        assert!(
            later[0].contains(r#"item="modified""#),
            "没 adopt 的预跑不该进缓存：{}",
            later[0]
        );
    });
}

// —— 预跑任意命令、结果只给一次（日志 2026-11-14-follow-overlap-decisions 的 T1）——

fn node_scan_args() -> Vec<String> {
    ["status", "-v", "--xml", "--", "Code@"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[test]
fn an_adopted_run_ahead_serves_exactly_one_identical_call() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    let ahead = run_ahead(&wc, vec![node_scan_args()]).expect("有命令就该起预跑");
    let _guard = ahead.adopt();
    // 预跑已经结束。这之后的改动，第一次调用看不见（拿的是预跑结果），第二次看得见
    std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
    let first = node_scan(&wc);
    assert!(
        !first.contains(r#"item="modified""#),
        "第一次应当拿预跑的结果：{first}"
    );
    let second = node_scan(&wc);
    assert!(
        second.contains(r#"item="modified""#),
        "结果只给一次，第二次必须真的重跑：{second}"
    );
}

#[test]
fn a_run_ahead_result_does_not_outlive_its_guard() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    drop(run_ahead(&wc, vec![node_scan_args()]).unwrap().adopt());
    std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
    assert!(
        node_scan(&wc).contains(r#"item="modified""#),
        "守卫 drop 之后，没取走的预跑结果必须作废"
    );
    // 没 adopt 就 drop 的同理（调用方中途报错返回）
    drop(run_ahead(&wc, vec![node_scan_args()]).unwrap());
    std::fs::write(fx.wc().join("Code/B.cs"), "edited\n").unwrap();
    assert!(
        entry_is_modified(&node_scan(&wc), "B.cs"),
        "没 adopt 就 drop 的预跑结果也不能留下"
    );
}

/// `svn status --xml` 里以 `name` 结尾的那条 entry 是不是 `item="modified"`。
fn entry_is_modified(xml: &str, name: &str) -> bool {
    xml.split("<entry").any(|e| {
        e.split('"').nth(1).is_some_and(|p| p.ends_with(name)) && e.contains(r#"item="modified""#)
    })
}

#[test]
fn a_bypassed_read_does_not_take_a_run_ahead_result() {
    // 「专门读最新的」那种重读（bypass_scan_cache）不能拿到起跑时的预跑结果；结束之后预跑结果
    // 还在，留给原来要它的那次调用（独立 review 第 4 条）
    let fx = svn_repo();
    let wc = fx.wc_str();
    let _guard = run_ahead(&wc, vec![node_scan_args()]).unwrap().adopt();
    std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
    assert!(
        entry_is_modified(&bypass_scan_cache(|| node_scan(&wc)), "A.cs"),
        "绕过时必须真的重读"
    );
    assert!(
        !entry_is_modified(&node_scan(&wc), "A.cs"),
        "绕过结束后预跑结果放回去了"
    );
}

#[test]
fn a_nested_run_ahead_leaves_the_outer_result_alone() {
    // 两个守卫放同一条命令：后放的让给先放的，drop 时也不删先放的（独立 review 第 5 条）
    let fx = svn_repo();
    let wc = fx.wc_str();
    let _outer = run_ahead(&wc, vec![node_scan_args()]).unwrap().adopt();
    std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
    drop(run_ahead(&wc, vec![node_scan_args()]).unwrap().adopt());
    assert!(
        !entry_is_modified(&node_scan(&wc), "A.cs"),
        "外层守卫的结果应当还在，而且没被内层（改动之后跑的）覆盖"
    );
}

#[test]
fn a_failed_run_ahead_hands_its_error_to_the_call() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    // 预跑时 New.cs 还没纳入版本控制，`svn info` 失败；之后把它 add 进来，真的重跑就会成功。
    // 所以调用拿到失败，只能是拿了预跑的结果（独立 review：只比错误码分不出来）
    std::fs::write(fx.wc().join("Code/New.cs"), "new\n").unwrap();
    let args: Vec<String> = ["info", "--xml", "--", "Code/New.cs@"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let _guard = run_ahead(&wc, vec![args]).unwrap().adopt();
    svn_cmd(&fx.wc(), &["add", "Code/New.cs"]);
    // 体检里断网、超时就是这一支：拿预跑的失败下结论，不再重跑一遍、再等一轮超时
    let err = run_svn(&wc, &["info", "--xml", "--", "Code/New.cs@"])
        .expect_err("预跑失败时应当把失败原样交出去");
    assert_eq!(err.code, "svn_cli");
    run_svn(&wc, &["info", "--xml", "--", "Code/New.cs@"])
        .expect("对照：结果只给一次，第二次真的重跑，add 之后成功");
    assert!(run_ahead(&wc, Vec::new()).is_none(), "没有命令不该起线程");
}

#[test]
fn every_lane_of_a_run_ahead_serves_its_own_calls_including_failures() {
    // 三道（计划 2026-11-30-follow-record-speedup.md §4.2）：每条命令的结果都交给参数相同的那次调用，
    // 与它在哪一道、哪一道先跑完无关；失败的那道照样把失败交出去
    let fx = svn_repo();
    let wc = fx.wc_str();
    std::fs::write(fx.wc().join("Code/New.cs"), "new\n").unwrap();
    let to_args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let status_a = to_args(&["status", "-v", "--xml", "--", "Code/A.cs@"]);
    let status_b = to_args(&["status", "-v", "--xml", "--", "Code/B.cs@"]);
    let info_new = to_args(&["info", "--xml", "--", "Code/New.cs@"]);
    let ahead = run_ahead_lanes(
        &wc,
        vec![vec![status_a], Vec::new(), vec![info_new, status_b]],
    )
    .expect("有命令就该起预跑");
    let _guard = ahead.adopt();
    // 预跑已经结束：之后的改动，拿预跑结果的那一次看不见；New.cs add 之后真的重跑会成功
    std::fs::write(fx.wc().join("Code/A.cs"), "edited\n").unwrap();
    std::fs::write(fx.wc().join("Code/B.cs"), "edited\n").unwrap();
    svn_cmd(&fx.wc(), &["add", "Code/New.cs"]);

    let a = run_svn(&wc, &["status", "-v", "--xml", "--", "Code/A.cs@"]).unwrap();
    assert!(
        !entry_is_modified(&a, "A.cs"),
        "第一道的结果应当交给它：{a}"
    );
    let b = run_svn(&wc, &["status", "-v", "--xml", "--", "Code/B.cs@"]).unwrap();
    assert!(
        !entry_is_modified(&b, "B.cs"),
        "第三道里排在失败之后的那条也要交出去：{b}"
    );
    run_svn(&wc, &["info", "--xml", "--", "Code/New.cs@"]).expect_err("第三道的失败应当原样交出去");
    // 只给一次
    assert!(entry_is_modified(
        &run_svn(&wc, &["status", "-v", "--xml", "--", "Code/A.cs@"]).unwrap(),
        "A.cs"
    ));
    assert!(
        run_ahead_lanes(&wc, vec![Vec::new(), Vec::new()]).is_none(),
        "全是空的道不该起线程"
    );
}

#[test]
fn reg_output_parsing_tolerates_a_missing_value() {
    // 查不到值时 reg 的输出里没有类型标记，必须给出空列表而不是把键名当目录。
    assert!(path_dirs_from_reg_output("ERROR: The system was unable to find").is_empty());
    assert!(path_dirs_from_reg_output("").is_empty());
}

// ── 多目标批量（计划 2026-11-09 Task 1） ─────────────────────────────────────

fn targets(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn an_empty_target_list_makes_no_batches() {
    // svn 不带 target 时作用于当前目录——整个工作副本。空列表必须一批都不切
    assert!(chunk_targets(&["status", "--"], &[], 100).is_empty());
}

#[test]
fn targets_are_cut_into_batches_by_command_line_length() {
    let t = targets(&["aaaa", "bbbb", "cccc", "dddd", "eeee"]);
    let head = ["info", "--xml", "--"];
    let base = cmdline_estimate(&head, &[]);
    // 每个 target 估 4 + 3 = 7；上限放得下两个
    let batches = chunk_targets(&head, &t, base + 14);
    assert_eq!(
        batches,
        vec![&t[0..2], &t[2..4], &t[4..5]],
        "按顺序切、不重排、不丢"
    );
    // 上限足够时就一批
    assert_eq!(chunk_targets(&head, &t, 24000), vec![&t[..]]);
}

#[test]
fn a_target_longer_than_the_limit_still_gets_a_batch_of_its_own() {
    // 切不开的单个 target 照样发出去，交给 svn 报错，而不是被静默丢掉
    let t = targets(&["short", &"x".repeat(200), "tail"]);
    let batches = chunk_targets(&["info", "--"], &t, 60);
    assert_eq!(batches, vec![&t[0..1], &t[1..2], &t[2..3]]);
}

#[test]
fn run_svn_targets_with_no_targets_starts_no_process() {
    // 工作目录不存在：一旦真起了进程就会报 io 错误
    let out = run_svn_targets("Z:/definitely/not/here", &["status", "--xml", "--"], &[]).unwrap();
    assert!(out.is_empty());
}

#[test]
fn run_svn_targets_returns_one_output_per_batch() {
    let fx = svn_repo();
    let wc = fx.wc_str();
    let out = run_svn_targets(
        &wc,
        &["info", "--xml", "--"],
        &targets(&["Code@", "Code/A.cs@"]),
    )
    .unwrap();
    assert_eq!(out.len(), 1, "两个短 target 一批");
    assert!(
        out[0].contains("path=\"Code\"") && out[0].contains("A.cs"),
        "{}",
        out[0]
    );
}

#[test]
fn run_svn_targets_fails_when_any_target_fails() {
    // 与逐个跑时第一个失败就 `?` 相同：不能拿到一半的结果当完整的
    let fx = svn_repo();
    let err = run_svn_targets(
        &fx.wc_str(),
        &["info", "--xml", "--"],
        &targets(&["Code@", "Nope@"]),
    )
    .expect_err("有一个 target 不存在");
    assert!(err.message.contains("Nope"), "{}", err.message);
}
