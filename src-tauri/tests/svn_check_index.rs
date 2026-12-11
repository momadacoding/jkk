#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 手动体检的磁盘树沿用上一次体检录出的索引（第 103 号 issue）。
//!
//! 缓存只关乎快慢。这里每条测试都拿**裸 git 从空索引录**的树作对照：缓存路径录出的树必须与它
//! 逐字节相同，否则体检就会因为缓存而多报或漏报。对照不调用被测代码。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::svn_check_index::{record_disk_tree, DiskTree, INDEX_FILE};
use app_lib::engine::svn_config::{read_config, SvnConfig};
use app_lib::engine::svn_health::Health;
use app_lib::engine::svn_init::{check_current_baseline, init_hybrid, InitRequest};
use app_lib::engine::svn_nested::NestedGit;
use app_lib::engine::svn_scope::WScope;
use std::path::Path;
use std::process::Command;
use svn_fixtures::{svn_repo_for_health, SvnFixture};

fn req(fx: &SvnFixture) -> InitRequest {
    InitRequest {
        repo_root: fx.wc_str(),
        whitelist: vec!["Code/".to_string()],
        extensions: vec![".cs".to_string()],
    }
}

fn git_in(wc: &Path, args: &[&str], index: Option<&Path>) -> String {
    let mut c = Command::new("git");
    c.current_dir(wc).args(args);
    if let Some(p) = index {
        c.env("GIT_INDEX_FILE", p);
    }
    let out = c.output().expect("git not found");
    assert!(
        out.status.success(),
        "git {args:?} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 对照：裸 git 从空索引 `add -A -- <pathspec>` 再 `write-tree`。与改造前体检的录法相同
/// （这几条测试都不尊重 `.gitignore`，没有要补回的文件）。
fn reference_tree(wc: &Path, pathspecs: &[&str]) -> String {
    let idx = wc.join(".git").join("reference-under-test.index");
    let _ = std::fs::remove_file(&idx);
    let mut args = vec!["add", "-A", "--"];
    args.extend_from_slice(pathspecs);
    git_in(wc, &args, Some(&idx));
    let tree = git_in(wc, &["write-tree"], Some(&idx));
    std::fs::remove_file(&idx).unwrap();
    tree
}

fn record(wc: &str, cfg: &SvnConfig) -> DiskTree {
    let scope = WScope::for_repo(wc, cfg).unwrap();
    record_disk_tree(wc, &scope, &NestedGit::default())
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}

fn hybrid() -> (SvnFixture, SvnConfig) {
    let fx = svn_repo_for_health();
    init_hybrid(&req(&fx)).unwrap();
    let cfg = read_config(&fx.wc_str()).unwrap();
    (fx, cfg)
}

/// `.git` 下的 `mygitclient-<pid>-…` 临时文件。录完必须一个不剩。
fn leftover_temp_files(wc: &Path) -> Vec<String> {
    std::fs::read_dir(wc.join(".git"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| {
            n.strip_prefix("mygitclient-")
                .and_then(|rest| rest.split('-').next())
                .is_some_and(|pid| pid.chars().all(|c| c.is_ascii_digit()) && !pid.is_empty())
        })
        .collect()
}

#[test]
fn the_first_check_records_from_scratch_and_the_second_reuses_it() {
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    let want = reference_tree(&fx.wc(), &["Code/"]);

    let first = record(&wc, &cfg);
    assert!(!first.reused, "没有缓存时只能从空索引录");
    assert_eq!(first.tree, want);

    let second = record(&wc, &cfg);
    assert!(second.reused, "第二次必须用上第一次留下的索引");
    assert_eq!(second.tree, want);

    assert!(
        leftover_temp_files(&fx.wc()).is_empty(),
        "临时索引没清干净：{:?}",
        leftover_temp_files(&fx.wc())
    );
}

#[test]
fn a_reused_index_follows_every_kind_of_disk_change() {
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    record(&wc, &cfg);

    // 改内容（长度也变）、新增、删除、白名单外新增、扩展名之外新增
    std::fs::write(fx.wc().join("Code/A.cs"), "changed after the first check\n").unwrap();
    std::fs::write(fx.wc().join("Code/New.cs"), "n\n").unwrap();
    std::fs::remove_file(fx.wc().join("Code/Deep/D.cs")).unwrap();
    std::fs::write(fx.wc().join("Outside.cs"), "o\n").unwrap();
    std::fs::write(fx.wc().join("Code/notes.txt"), "t\n").unwrap();

    let got = record(&wc, &cfg);
    assert!(got.reused);
    assert_eq!(got.tree, reference_tree(&fx.wc(), &["Code/"]));
}

#[test]
fn a_racily_clean_entry_is_rehashed_when_its_stat_still_matches() {
    // racy git 的形态：文件改了，size、mtime 都与缓存条目相同（ctime 不参与比较），只有
    // 「条目 mtime 不早于索引文件自己的 mtime」能让 git 起疑、重新读内容。缓存索引复制时丢了
    // mtime（拿到「现在」），这个条目就会被当成干净的、沿用旧 blob。
    //
    // 现场靠手工摆：改内容后把文件 mtime 设回原值，再把缓存索引的 mtime 设成同一时刻。
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    git_in(&fx.wc(), &["config", "core.trustctime", "false"], None);
    record(&wc, &cfg);

    let file = fx.wc().join("Code/A.cs");
    let m0 = std::fs::metadata(&file).unwrap().modified().unwrap();
    std::fs::write(&file, "v9\n").unwrap(); // 与 "v1\n" 同长度
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(m0)
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(fx.wc().join(".git").join(INDEX_FILE))
        .unwrap()
        .set_modified(m0)
        .unwrap();

    let got = record(&wc, &cfg);
    assert!(got.reused, "要测的是缓存路径本身，不是退回空索引");
    assert_eq!(got.tree, reference_tree(&fx.wc(), &["Code/"]));
}

#[test]
fn a_cached_symlink_entry_does_not_lend_its_mode_to_a_regular_file() {
    // `core.symlinks=false`（Git for Windows 默认）时，git 对「索引里是链接、磁盘上是普通文件」
    // 的路径沿用 120000，而从空索引录给 100644。缓存里留着链接条目、之后那个路径换成了普通
    // 文件，磁盘树就与从空索引录的不同，体检会把一份好基线报成撒谎（独立 review 第 1 条）。
    //
    // Windows 上建真符号链接要特权，这里直接把缓存索引里的条目改成 120000 来摆这个现场。
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    git_in(&fx.wc(), &["config", "core.symlinks", "false"], None);
    record(&wc, &cfg);

    let cached = fx.wc().join(".git").join(INDEX_FILE);
    let oid = git_in(&fx.wc(), &["hash-object", "Code/A.cs"], None);
    git_in(
        &fx.wc(),
        &[
            "update-index",
            "--cacheinfo",
            &format!("120000,{oid},Code/A.cs"),
        ],
        Some(&cached),
    );

    let got = record(&wc, &cfg);
    assert!(got.reused);
    let want = reference_tree(&fx.wc(), &["Code/"]);
    assert_eq!(got.tree, want);
}

#[test]
fn narrowing_the_whitelist_drops_cached_entries_outside_it() {
    // 缓存里的条目是已跟踪文件，`add -A -- <W>` 不会摘掉 W 之外的它们。不先剔掉的话，
    // 磁盘树就比从空索引录的多出 `Code/A.cs`。
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    record(&wc, &cfg);

    let narrowed = SvnConfig {
        whitelist: vec!["Code/Deep/".to_string()],
        ..cfg.clone()
    };
    let got = record(&wc, &narrowed);
    assert!(got.reused);
    assert_eq!(got.tree, reference_tree(&fx.wc(), &["Code/Deep/"]));
}

#[test]
fn a_new_ignore_rule_drops_the_cached_entry_it_hides() {
    // 已跟踪文件不受忽略规则影响：缓存里有 `Code/A.cs`、之后它被 exclude 挡住，`add -A`
    // 会把它留下，而从空索引录不会收它。
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    record(&wc, &cfg);

    let exclude = fx.wc().join(".git/info/exclude");
    let mut text = std::fs::read_to_string(&exclude).unwrap();
    text.push_str("\n/Code/A.cs\n");
    std::fs::write(&exclude, text).unwrap();

    let got = record(&wc, &cfg);
    // 录完的集合核对会兜住，但那是退回空索引重录；这里要的是剔除本身做对了
    assert!(got.reused);
    assert_eq!(got.tree, reference_tree(&fx.wc(), &["Code/"]));
}

#[test]
fn a_new_clean_filter_on_a_path_rehashes_that_file() {
    // stat 没变的文件 git 不会重新 clean。属性变了还沿用缓存里的 blob，录出的就是旧规则的结果，
    // 体检会放过一个按现行规则录得不对的基线。
    //
    // 过滤器在第一次体检前就配好：只有属性变、配置不变，才测得到逐个文件的判据——配置一变
    // 整份缓存就作废了（下一条测试）。
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    git_in(
        &fx.wc(),
        &["config", "filter.upper.clean", "tr a-z A-Z"],
        None,
    );
    record(&wc, &cfg);

    let attrs = fx.wc().join(".git/info/attributes");
    let mut text = std::fs::read_to_string(&attrs).unwrap();
    text.push_str("Code/A.cs filter=upper\n");
    std::fs::write(&attrs, text).unwrap();

    let got = record(&wc, &cfg);
    assert!(got.reused, "只有一个文件的属性变了，其余照样沿用");
    let want = reference_tree(&fx.wc(), &["Code/"]);
    assert_eq!(got.tree, want);
    assert_eq!(
        git_in(
            &fx.wc(),
            &["cat-file", "blob", &format!("{want}:Code/A.cs")],
            None
        ),
        "V1",
        "前提：对照真的按新过滤器录了"
    );
}

#[test]
fn a_changed_filter_definition_discards_the_whole_cache() {
    // 属性没变、过滤器的命令变了：每个文件 `check-attr` 都一样，只有配置能看出来
    let (fx, cfg) = hybrid();
    let wc = fx.wc_str();
    git_in(
        &fx.wc(),
        &["config", "filter.upper.clean", "tr a-z A-Z"],
        None,
    );
    let attrs = fx.wc().join(".git/info/attributes");
    let mut text = std::fs::read_to_string(&attrs).unwrap();
    text.push_str("Code/A.cs filter=upper\n");
    std::fs::write(&attrs, text).unwrap();
    record(&wc, &cfg);

    git_in(&fx.wc(), &["config", "filter.upper.clean", "cat"], None);

    let got = record(&wc, &cfg);
    assert!(!got.reused, "过滤器配置变了，整份缓存都不能信");
    assert_eq!(got.tree, reference_tree(&fx.wc(), &["Code/"]));
}

/// 用裸 git 管道命令改 `svn/base`：`edits` 里的路径换成给定内容（不在树里的就新增），
/// commit 说明（含 trailer）原样照抄。造的是「有人手工在 svn/base 上提交过」。
fn tamper_baseline(wc: &Path, edits: &[(&str, &str)]) {
    let idx = wc.join(".git").join("tamper-under-test.index");
    let _ = std::fs::remove_file(&idx);
    git_in(wc, &["read-tree", "refs/heads/svn/base"], Some(&idx));
    for (path, content) in edits {
        let blob_file = wc.join(".git").join("tamper-blob.tmp");
        std::fs::write(&blob_file, content).unwrap();
        let oid = git_in(
            wc,
            &["hash-object", "-w", &blob_file.to_string_lossy()],
            None,
        );
        std::fs::remove_file(&blob_file).unwrap();
        git_in(
            wc,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{oid},{path}"),
            ],
            Some(&idx),
        );
    }
    let tree = git_in(wc, &["write-tree"], Some(&idx));
    std::fs::remove_file(&idx).unwrap();
    let old = git_in(wc, &["rev-parse", "refs/heads/svn/base"], None);
    let msg = git_in(wc, &["log", "-1", "--format=%B", &old], None);
    let new = git_in(wc, &["commit-tree", &tree, "-p", &old, "-m", &msg], None);
    git_in(wc, &["update-ref", "refs/heads/svn/base", &new, &old], None);
}

#[test]
fn a_baseline_edited_after_a_cached_check_is_still_reported() {
    // 体检的价值在于独立：磁盘树不能借被检查的基线树起步。先体检一次留下缓存，再手工改坏
    // 基线（一个文件内容不对、一个白名单外的文件混了进来），第二次体检必须两处都报出来。
    let (fx, _cfg) = hybrid();
    let wc = fx.wc_str();
    assert!(matches!(
        check_current_baseline(&wc).unwrap(),
        Health::Verified { .. }
    ));

    tamper_baseline(
        &fx.wc(),
        &[("Code/A.cs", "tampered\n"), ("Outside.cs", "o\n")],
    );

    match check_current_baseline(&wc).unwrap() {
        Health::Lying { files } => {
            assert!(files.contains(&"Code/A.cs".to_string()), "{files:?}");
            assert!(files.contains(&"Outside.cs".to_string()), "{files:?}");
        }
        other => panic!("基线被改坏了，必须报 Lying，实际：{other:?}"),
    }
}

#[test]
fn repeated_health_checks_on_a_good_baseline_stay_verified() {
    let (fx, _cfg) = hybrid();
    let wc = fx.wc_str();
    for round in 0..3 {
        let h = check_current_baseline(&wc).unwrap();
        assert!(matches!(h, Health::Verified { .. }), "第 {round} 次：{h:?}");
    }
    assert!(leftover_temp_files(&fx.wc()).is_empty());
}
