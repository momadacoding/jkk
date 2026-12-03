#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 「纳入更多扩展名」（计划 2026-12-03-svn-append-extensions）。
//!
//! 全部在临时 fixture 上跑：白名单 `Code/`、扩展名 `.cs` 建库，之后追加 `.md`。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::commands::svn::{
    svn_append_extensions, svn_extensions, svn_extensions_preview, svn_sync_status,
};
use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_config::{read_config, set_extensions, set_svn_user};
use app_lib::engine::svn_exclude::{generate_exclude, write_exclude};
use app_lib::engine::svn_extend::{append_extensions, preview_extensions};
use app_lib::engine::svn_follow::{follow, FollowOutcome};
use app_lib::engine::svn_init::{init_hybrid, rebuild_baseline, InitRequest};
use std::path::{Path, PathBuf};
use std::process::Command;
use svn_fixtures::{file_url, svn_cmd, SvnFixture};
use tempfile::TempDir;

fn run(dir: &Path, program: &str, args: &[&str]) {
    let out = Command::new(program)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// r1：`Code/A.cs`、`Code/a.md`、`Code/b.md`、`Code/e.md`，白名单外 `Art/x.psd`。建库（`Code/` + `.cs`）
/// 之后停在 `work` 分支上。
fn fixture() -> SvnFixture {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    run(&root, "svnadmin", &["create", "repo"]);
    let url = file_url(&root.join("repo"));
    run(
        &root,
        "svn",
        &["checkout", &url, "wc1", "--non-interactive"],
    );
    let wc = root.join("wc1");
    std::fs::create_dir_all(wc.join("Code")).unwrap();
    std::fs::create_dir_all(wc.join("Art")).unwrap();
    for (rel, s) in [
        ("Code/A.cs", "a-cs\n"),
        ("Code/a.md", "a1\n"),
        ("Code/b.md", "b1\n"),
        ("Code/e.md", "e1\n"),
        ("Art/x.psd", "psd\n"),
    ] {
        std::fs::write(wc.join(rel), s).unwrap();
    }
    run(&wc, "svn", &["add", "Code", "Art", "--non-interactive"]);
    run(&wc, "svn", &["commit", "-m", "r1", "--non-interactive"]);
    run(&wc, "svn", &["update", "--non-interactive"]);
    init_hybrid(&InitRequest {
        repo_root: wc.to_string_lossy().to_string(),
        whitelist: vec!["Code/".to_string()],
        extensions: vec![".cs".to_string()],
    })
    .expect("fixture：建库失败");
    SvnFixture { dir }
}

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args)
        .unwrap_or_else(|e| panic!("git {args:?}: {}", e.message))
        .trim_end()
        .to_string()
}

fn exts(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn config_file(fx: &SvnFixture) -> PathBuf {
    fx.wc().join(".git").join("mygitclient.json")
}

fn exclude_file(fx: &SvnFixture) -> PathBuf {
    fx.wc().join(".git").join("info").join("exclude")
}

/// 配置、exclude、基线三样的快照：拒绝或失败之后必须逐字节相同。
fn snapshot(fx: &SvnFixture) -> (Vec<u8>, Vec<u8>, String) {
    (
        std::fs::read(config_file(fx)).unwrap(),
        std::fs::read(exclude_file(fx)).unwrap(),
        git(fx, &["rev-parse", "svn/base"]),
    )
}

/// `.git` 与 `.git/info` 里不该留下的东西：备份、临时文件、`exclude.bak`。
fn leftovers(fx: &SvnFixture) -> Vec<String> {
    let mut out = Vec::new();
    for dir in [fx.wc().join(".git"), fx.wc().join(".git").join("info")] {
        for e in std::fs::read_dir(dir).unwrap() {
            let name = e.unwrap().file_name().to_string_lossy().to_string();
            if name.contains(".bak") || name.contains(".tmp") {
                out.push(name);
            }
        }
    }
    out
}

/// 本地改 a.md、`svn add` c.md、新建不进 SVN 的 d.md。
fn dirty_the_md_files(fx: &SvnFixture) {
    let wc = fx.wc();
    std::fs::write(wc.join("Code/a.md"), "a1 local edit\n").unwrap();
    std::fs::write(wc.join("Code/c.md"), "c new\n").unwrap();
    svn_cmd(&wc, &["add", "Code/c.md", "--non-interactive"]);
    std::fs::write(wc.join("Code/d.md"), "d scratch\n").unwrap();
}

#[test]
fn preview_counts_what_the_new_extension_would_bring_in_without_writing_anything() {
    let fx = fixture();
    dirty_the_md_files(&fx);
    let before = snapshot(&fx);

    let p = preview_extensions(&fx.wc_str(), &exts(&[".md"])).unwrap();

    assert_eq!(p.current, exts(&[".cs"]));
    assert_eq!(p.added, exts(&[".md"]));
    // 磁盘上 a b c d e 五个 .md
    assert_eq!(p.files, 5);
    assert_eq!(p.modified.paths, exts(&["Code/a.md"]));
    assert_eq!(p.modified.total, 1);
    assert_eq!(p.svn_added.paths, exts(&["Code/c.md"]));
    assert_eq!(p.unversioned, 1, "d.md 不在 SVN 里");
    assert!(p.blocking.paths.is_empty(), "{:?}", p.blocking);
    assert_eq!(snapshot(&fx), before, "预览什么都不写");
}

#[test]
fn appending_an_extension_records_server_content_and_follow_shows_local_edits() {
    let fx = fixture();
    dirty_the_md_files(&fx);
    let disk_a = std::fs::read(fx.wc().join("Code/a.md")).unwrap();
    let old_base = git(&fx, &["rev-parse", "svn/base"]);
    // 配置里放一个这个版本不认识的字段：只改 extensions 一个键
    let raw = std::fs::read_to_string(config_file(&fx)).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    doc["futureField"] = serde_json::json!(42);
    std::fs::write(
        config_file(&fx),
        serde_json::to_string_pretty(&doc).unwrap(),
    )
    .unwrap();

    let report = append_extensions(&fx.wc_str(), &exts(&[".md"])).unwrap();

    assert_eq!(report.added, exts(&[".md"]));
    assert_eq!(report.extensions, exts(&[".cs", ".md"]));
    assert_eq!(report.rebuild.old_baseline, old_base);
    // 配置：只多了 .md，不认识的字段原样
    let cfg = read_config(&fx.wc_str()).unwrap();
    assert_eq!(cfg.extensions, exts(&[".cs", ".md"]));
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(config_file(&fx)).unwrap()).unwrap();
    assert_eq!(doc["futureField"], serde_json::json!(42));
    // exclude 等于按新配置生成的
    assert_eq!(
        std::fs::read_to_string(exclude_file(&fx)).unwrap(),
        generate_exclude(&cfg.whitelist, &cfg.extensions)
    );
    // 基线：a.md 是 SVN BASE 的内容，b.md、e.md 在；已 svn add 的 c.md、不在 SVN 里的 d.md 不在
    let base_files = git(&fx, &["ls-tree", "-r", "--name-only", "svn/base"]);
    let base_files: Vec<&str> = base_files.lines().collect();
    assert_eq!(
        base_files,
        ["Code/A.cs", "Code/a.md", "Code/b.md", "Code/e.md"]
    );
    assert_eq!(git(&fx, &["show", "svn/base:Code/a.md"]), "a1");
    assert_eq!(
        std::fs::read(fx.wc().join("Code/a.md")).unwrap(),
        disk_a,
        "磁盘不动"
    );
    // HEAD 不动：分支落后新基线，等前端发起跟进
    assert!(git(&fx, &["ls-tree", "-r", "--name-only", "HEAD"])
        .lines()
        .all(|l| !l.ends_with(".md")));
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));

    // 前端接着调的「跟进」：对象层重放，磁盘上的改动变成未暂存的修改
    match follow(&fx.wc_str(), "test-extend").unwrap() {
        FollowOutcome::Done { .. } => {}
        other => panic!("跟进应当直接完成：{other:?}"),
    }
    assert_eq!(git(&fx, &["show", "HEAD:Code/a.md"]), "a1");
    let status = git(&fx, &["status", "--porcelain", "--untracked-files=all"]);
    let mut lines: Vec<&str> = status.lines().collect();
    lines.sort();
    assert_eq!(lines, [" M Code/a.md", "?? Code/c.md", "?? Code/d.md"]);
    assert_eq!(std::fs::read(fx.wc().join("Code/a.md")).unwrap(), disk_a);
}

#[test]
fn a_locally_deleted_file_of_the_new_extension_blocks_the_append() {
    // 删掉的文件会按 BASE 录进基线，而 HEAD 与磁盘都没有：跟进会要求手动跟进，手动跟进又会把文件
    // 写回磁盘，等于撤销用户的 svn rm（决策日志「方案取舍」）
    let fx = fixture();
    svn_cmd(&fx.wc(), &["rm", "Code/e.md", "--non-interactive"]);
    std::fs::remove_file(fx.wc().join("Code/b.md")).unwrap();
    let before = snapshot(&fx);

    let p = preview_extensions(&fx.wc_str(), &exts(&[".md"])).unwrap();
    assert_eq!(p.blocking.total, 2);
    let blocking: Vec<(&str, &str)> = p
        .blocking
        .paths
        .iter()
        .map(|b| (b.path.as_str(), b.status.as_str()))
        .collect();
    assert_eq!(
        blocking,
        [("Code/b.md", "missing"), ("Code/e.md", "deleted")]
    );

    let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_extensions_blocked", "{}", err.message);
    assert!(err.message.contains("Code/e.md"), "{}", err.message);
    assert_eq!(snapshot(&fx), before, "拒绝时什么都不写");
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn a_failed_rebuild_puts_config_and_exclude_back_byte_for_byte() {
    // 不尊重 .gitignore 的仓库里，一个 .gitignore 挡住了 *.md：重建的纳入集合预检报
    // include_set_mismatch，指针没动；配置与 exclude 必须原样回来，否则各处都会卡在不一致上
    let fx = fixture();
    std::fs::write(fx.wc().join("Code/.gitignore"), "*.md\n").unwrap();
    let before = snapshot(&fx);

    let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("重建必须失败");
    assert_eq!(err.code, "include_set_mismatch", "{}", err.message);
    assert!(err.message.contains("原样还原"), "{}", err.message);
    assert_eq!(snapshot(&fx), before);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn an_externally_advanced_working_copy_is_refused_until_followed() {
    // 自己用 TortoiseSVN 提交了 A.cs：判定是 ExternallyAdvanced。这时追加会把「跟进」混进来，先拒
    let fx = fixture();
    std::fs::write(fx.wc().join("Code/A.cs"), "a-cs 2\n").unwrap();
    svn_cmd(
        &fx.wc(),
        &["commit", "-m", "tsvn", "--non-interactive", "Code/A.cs"],
    );
    let before = snapshot(&fx);

    let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_extensions_not_in_sync", "{}", err.message);
    assert_eq!(snapshot(&fx), before);
}

#[test]
fn a_branch_behind_the_baseline_is_refused_until_followed() {
    let fx = fixture();
    rebuild_baseline(&fx.wc_str()).unwrap();
    let before = snapshot(&fx);

    let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_extensions_not_in_sync", "{}", err.message);
    assert!(err.message.contains("跟进"), "{}", err.message);
    assert_eq!(snapshot(&fx), before);
}

#[test]
fn bad_or_redundant_extensions_are_refused_before_anything_runs() {
    let fx = fixture();
    let before = snapshot(&fx);
    for bad in [
        vec![],
        vec!["  "],
        vec!["*"],
        vec![".cs"],
        vec![".CS"],
        vec!["md"],
        vec![".ｍｄ"],
        vec![".md."],
        // 已被 .cs 覆盖：W-file 按后缀判，追加了也不多收一个文件
        vec![".x.cs"],
        vec![".X.CS"],
    ] {
        let err = preview_extensions(&fx.wc_str(), &exts(&bad)).expect_err("预览必须拒绝");
        assert_eq!(
            err.code, "svn_extensions_invalid",
            "{bad:?}: {}",
            err.message
        );
        let err = append_extensions(&fx.wc_str(), &exts(&bad)).expect_err("执行必须拒绝");
        assert_eq!(
            err.code, "svn_extensions_invalid",
            "{bad:?}: {}",
            err.message
        );
    }
    assert_eq!(snapshot(&fx), before);
    // 同一批里大小写不同的重复只算一次，空白去掉
    let p = preview_extensions(&fx.wc_str(), &exts(&[" .md", ".MD", ".json"])).unwrap();
    assert_eq!(p.added, exts(&[".md", ".json"]));
}

#[test]
fn an_unversioned_directory_counts_each_new_file_under_it() {
    // svn status 对不进 SVN 的目录只报一条（`?  Code/notes`），预览要按其下新纳入的文件计数，
    // 别的扩展名不算
    let fx = fixture();
    let notes = fx.wc().join("Code").join("notes");
    std::fs::create_dir_all(notes.join("deep")).unwrap();
    std::fs::write(notes.join("x.md"), "x\n").unwrap();
    std::fs::write(notes.join("deep").join("y.md"), "y\n").unwrap();
    std::fs::write(notes.join("z.psd"), "z\n").unwrap();

    let p = preview_extensions(&fx.wc_str(), &exts(&[".md"])).unwrap();
    assert_eq!(p.unversioned, 2);
    assert_eq!(p.files, 5, "a.md、b.md、e.md 与目录下两个 .md");
}

fn config_backup(fx: &SvnFixture) -> PathBuf {
    fx.wc().join(".git").join("mygitclient.json.jkk-append.bak")
}

fn exclude_backup(fx: &SvnFixture) -> PathBuf {
    fx.wc()
        .join(".git")
        .join("info")
        .join("exclude.jkk-append.bak")
}

/// 进程在重建中途退出的现场：备份已写、配置与 exclude 已换成新扩展名，基线没动。
fn interrupted_before_the_baseline_moved(fx: &SvnFixture) {
    std::fs::copy(config_file(fx), config_backup(fx)).unwrap();
    std::fs::copy(exclude_file(fx), exclude_backup(fx)).unwrap();
    set_extensions(&fx.wc_str(), &exts(&[".cs", ".md"])).unwrap();
    write_exclude(
        &fx.wc_str(),
        &generate_exclude(&["Code/".to_string()], &exts(&[".cs", ".md"])),
    )
    .unwrap();
}

#[test]
fn an_append_interrupted_before_the_baseline_moved_is_rolled_back_when_the_dialog_opens() {
    // 配置、exclude 说有 .md，基线里没有：各处都会报纳入集合不一致。打开框（读清单）时按基线判断
    // 那次没成，把原件写回、删掉备份，之后可以照常再纳入
    let fx = fixture();
    let before = snapshot(&fx);
    interrupted_before_the_baseline_moved(&fx);

    let current = svn_extensions(fx.wc_str()).expect("打开框时收拾");
    assert_eq!(current, exts(&[".cs"]));
    assert_eq!(snapshot(&fx), before, "原件逐字节写回，基线不动");
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));

    append_extensions(&fx.wc_str(), &exts(&[".md"])).expect("收拾之后照常纳入");
    assert_eq!(
        read_config(&fx.wc_str()).unwrap().extensions,
        exts(&[".cs", ".md"])
    );
}

#[test]
fn the_append_itself_also_settles_an_interrupted_run_first() {
    let fx = fixture();
    interrupted_before_the_baseline_moved(&fx);

    append_extensions(&fx.wc_str(), &exts(&[".md"])).expect("先收拾，再纳入");
    assert_eq!(
        read_config(&fx.wc_str()).unwrap().extensions,
        exts(&[".cs", ".md"])
    );
    assert!(git(&fx, &["ls-tree", "-r", "--name-only", "svn/base"]).contains("Code/b.md"));
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn an_append_that_finished_but_could_not_delete_its_backups_keeps_the_result() {
    // 基线已经换成带 .md 的（指针发布了），只是备份没删掉（比如被杀毒软件占着）：那次是成了的，
    // 只删备份，不许把配置退回去——否则配置与基线又不一致
    let fx = fixture();
    let (old_config, old_exclude, _) = snapshot(&fx);
    append_extensions(&fx.wc_str(), &exts(&[".md"])).unwrap();
    let after = snapshot(&fx);
    std::fs::write(config_backup(&fx), &old_config).unwrap();
    std::fs::write(exclude_backup(&fx), &old_exclude).unwrap();

    assert_eq!(svn_extensions(fx.wc_str()).unwrap(), exts(&[".cs", ".md"]));
    assert_eq!(snapshot(&fx), after);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn the_mismatch_report_points_at_an_append_interrupted_between_config_and_exclude() {
    // 配置换了、exclude 还没换时退出：别处都报纳入集合不一致，报告里要指出去哪儿收拾
    let fx = fixture();
    std::fs::copy(config_file(&fx), config_backup(&fx)).unwrap();
    std::fs::copy(exclude_file(&fx), exclude_backup(&fx)).unwrap();
    set_extensions(&fx.wc_str(), &exts(&[".cs", ".md"])).unwrap();

    let err = rebuild_baseline(&fx.wc_str()).expect_err("配置与规则不一致");
    assert_eq!(err.code, "include_set_mismatch", "{}", err.message);
    assert!(err.message.contains("纳入更多扩展名"), "{}", err.message);
}

#[test]
fn an_unreadable_backup_is_left_alone_and_explained() {
    // 认不出备份里是什么，就不替人做主：原样留着，说清楚怎么手工收拾
    let fx = fixture();
    std::fs::write(config_backup(&fx), "{}").unwrap();
    let before = snapshot(&fx);

    let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_extensions_backup_exists", "{}", err.message);
    assert!(err.message.contains("jkk-append.bak"), "{}", err.message);
    assert!(err.message.contains("复制回原位置"), "{}", err.message);
    let err = svn_extensions(fx.wc_str()).expect_err("打开框也报出来");
    assert_eq!(err.code, "svn_extensions_backup_exists", "{}", err.message);
    assert_eq!(snapshot(&fx), before);
    assert_eq!(std::fs::read_to_string(config_backup(&fx)).unwrap(), "{}");
}

#[test]
fn the_sync_status_check_settles_an_interrupted_append_without_opening_the_dialog() {
    // 最常见的中断：重建跑到一半关了窗口。配置与 exclude 都是新的、彼此一致，纳入集合核对不报错，
    // 新纳入的文件挂成未跟踪。打开仓库就会查一次同步状态，在那里收拾掉（第二轮 review 第 M-A 条）
    let fx = fixture();
    let before = snapshot(&fx);
    interrupted_before_the_baseline_moved(&fx);

    svn_sync_status(fx.wc_str()).expect("查同步状态");
    assert_eq!(snapshot(&fx), before);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn a_rollback_puts_back_only_the_extensions_and_keeps_keys_changed_since() {
    // 中断之后、收拾之前用户在设置里存了 SVN 用户名（它不拿同步锁）：整份写回备份会把它抹掉
    let fx = fixture();
    interrupted_before_the_baseline_moved(&fx);
    set_svn_user(&fx.wc_str(), "alice").unwrap();

    svn_extensions(fx.wc_str()).expect("收拾");
    let cfg = read_config(&fx.wc_str()).unwrap();
    assert_eq!(cfg.extensions, exts(&[".cs"]));
    assert_eq!(cfg.svn_user.as_deref(), Some("alice"));
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn a_damaged_exclude_backup_is_regenerated_instead_of_copied_back() {
    // 断电时备份没写完（全零）：照抄回去会丢掉 .svn/ 那一行，git add -A 就会收进 wc.db
    let fx = fixture();
    let before = snapshot(&fx);
    interrupted_before_the_baseline_moved(&fx);
    std::fs::write(exclude_backup(&fx), [0u8; 64]).unwrap();

    svn_extensions(fx.wc_str()).expect("收拾");
    let exclude = std::fs::read_to_string(exclude_file(&fx)).unwrap();
    assert_eq!(
        exclude,
        generate_exclude(&["Code/".to_string()], &exts(&[".cs"]))
    );
    assert!(exclude.lines().any(|l| l == ".svn/"), "{exclude}");
    assert_eq!(snapshot(&fx).0, before.0);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn a_finished_append_whose_backup_deletion_stopped_halfway_is_kept() {
    // 删备份删到一半：配置的备份没了，只剩 exclude 的
    let fx = fixture();
    let (_, old_exclude, _) = snapshot(&fx);
    append_extensions(&fx.wc_str(), &exts(&[".md"])).unwrap();
    let after = snapshot(&fx);
    std::fs::write(exclude_backup(&fx), &old_exclude).unwrap();

    assert_eq!(svn_extensions(fx.wc_str()).unwrap(), exts(&[".cs", ".md"]));
    assert_eq!(snapshot(&fx), after);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn a_rollback_that_stopped_after_the_config_is_finished_for_the_exclude() {
    // 写回写到一半：配置已经写回、它的备份已删，exclude 还是新的
    let fx = fixture();
    let before = snapshot(&fx);
    interrupted_before_the_baseline_moved(&fx);
    std::fs::copy(config_backup(&fx), config_file(&fx)).unwrap();
    std::fs::remove_file(config_backup(&fx)).unwrap();

    svn_extensions(fx.wc_str()).expect("收拾");
    assert_eq!(snapshot(&fx), before);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn a_rollback_without_an_exclude_backup_regenerates_only_a_switched_exclude() {
    // 配置的备份在、exclude 的没在：exclude 已经换成新的就按旧清单重新生成
    let fx = fixture();
    let before = snapshot(&fx);
    interrupted_before_the_baseline_moved(&fx);
    std::fs::remove_file(exclude_backup(&fx)).unwrap();

    svn_extensions(fx.wc_str()).expect("收拾");
    assert_eq!(snapshot(&fx), before);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn an_unfinished_merge_or_a_held_index_lock_is_refused_before_anything_changes() {
    // 跟进在这两种情况下都拒绝（`check_git_idle`、`require_index_free`），纳入也就不能做
    let fx = fixture();
    let before = snapshot(&fx);
    let git_dir = fx.wc().join(".git");
    for marker in ["MERGE_HEAD", "index.lock"] {
        let head = git(&fx, &["rev-parse", "HEAD"]);
        std::fs::write(git_dir.join(marker), format!("{head}\n")).unwrap();
        let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("必须拒绝");
        assert_eq!(
            err.code, "svn_extensions_git_busy",
            "{marker}: {}",
            err.message
        );
        std::fs::remove_file(git_dir.join(marker)).unwrap();
    }
    assert_eq!(snapshot(&fx), before);
}

#[test]
fn a_detached_head_is_refused_before_anything_changes() {
    // 不拒的话基线已经换了，跟进却因为 HEAD 没附着拒绝：新纳入的文件挂成未跟踪，Stash -u 会把
    // 本地改过的也收走
    let fx = fixture();
    git(&fx, &["checkout", "--detach"]);
    let before = snapshot(&fx);

    let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_extensions_needs_branch", "{}", err.message);
    assert_eq!(snapshot(&fx), before);
    assert!(leftovers(&fx).is_empty(), "{:?}", leftovers(&fx));
}

#[test]
fn being_on_the_baseline_branch_is_refused_before_anything_changes() {
    let fx = fixture();
    git(&fx, &["checkout", "svn/base"]);
    let before = snapshot(&fx);

    let err = append_extensions(&fx.wc_str(), &exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_extensions_needs_branch", "{}", err.message);
    assert_eq!(snapshot(&fx), before);
}

#[test]
fn the_json_the_frontend_reads_uses_camel_case_field_names() {
    // 前端按这些名字读（`src/store/repoStore.ts` 的类型），serde 的 rename 哪天被删掉只会在运行时
    // 静默读到 undefined（AGENTS.md §7.3）
    let fx = fixture();
    dirty_the_md_files(&fx);
    svn_cmd(&fx.wc(), &["rm", "Code/e.md", "--non-interactive"]);
    let p = svn_extensions_preview(fx.wc_str(), exts(&[".md"])).unwrap();
    let v = serde_json::to_value(&p).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "added",
            "blocking",
            "current",
            "files",
            "modified",
            "svnAdded",
            "unversioned"
        ]
    );
    assert_eq!(v["svnAdded"]["paths"], serde_json::json!(["Code/c.md"]));
    assert_eq!(v["svnAdded"]["total"], serde_json::json!(1));
    assert_eq!(
        v["blocking"]["paths"],
        serde_json::json!([{ "path": "Code/e.md", "status": "deleted" }])
    );

    svn_cmd(&fx.wc(), &["revert", "Code/e.md", "--non-interactive"]);
    let r = svn_append_extensions(fx.wc_str(), exts(&[".md"])).unwrap();
    let v = serde_json::to_value(&r).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["added", "extensions", "rebuild"]);
    assert!(v["rebuild"]["newBaseline"].is_string());
}

#[test]
fn the_commands_refuse_a_plain_directory_without_creating_dot_git() {
    // 锁文件落在 `.git` 里：对着一个没建过库的目录拿锁会凭空建出 `.git`（hold_for_baseline_move 的注释）
    let dir = TempDir::new().unwrap();
    let path = dir.path().to_string_lossy().to_string();
    let err = svn_extensions_preview(path.clone(), exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_not_hybrid");
    let err = svn_append_extensions(path, exts(&[".md"])).expect_err("必须拒绝");
    assert_eq!(err.code, "svn_not_hybrid");
    assert!(!dir.path().join(".git").exists());
}
