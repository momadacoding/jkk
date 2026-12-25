#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! Local-Only 泄漏按 hunk 判定（计划 Task 7；分析 §6.5 F3、§6.11.2；日志 W21）。
//!
//! 被测对象只读对象（B = Local-Only commit 的父提交、L、NEW），与 SVN 无关，所以 fixture
//! 是 `TempDir` 里 `git init` 的纯 git 临时仓库，B / L / NEW 都在对象层造（临时索引 +
//! `commit-tree`，参照 `svn_replay.rs`），不经过工作区。跑完随 `TempDir` 删除。

use app_lib::engine::git_cli::{run_git, run_git_env, run_git_stdin_env};
use app_lib::engine::svn_leak::{
    check_on_disk, leak_message, leak_message_en, local_only_leaks, local_only_leaks_on_disk, Leak,
    LeakVerdict,
};
use app_lib::engine::svn_replay::{commits_between, ReplayCodes, ReplayCommit};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

const CODES: ReplayCodes = ReplayCodes {
    conflict: "t_conflict",
    too_old: "t_too_old",
    too_old_message: "git 太旧",
    failed: "t_failed",
};

/// 路径带空格与中文：判定要按仓库相对路径逐字节对上 `changed_paths`。
const F: &str = "Code/日志 f.cs";
const OTHER: &str = "Code/other.cs";
const BIN: &str = "Art/x.bin";

const LOG: &str = "log(\"enter\")";
const LOG_OFF: &str = "-- log(\"enter\")";

struct Repo {
    dir: TempDir,
}

impl Repo {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let r = Self { dir };
        r.git(&["init", "-q"]);
        r.git(&["config", "user.name", "Test"]);
        r.git(&["config", "user.email", "test@test.com"]);
        r
    }

    fn s(&self) -> String {
        self.dir.path().to_string_lossy().to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        run_git(&self.s(), args).unwrap().trim().to_string()
    }
}

enum Ch<'a> {
    Put(&'a str, &'a [u8]),
    Del(&'a str),
}

static SEQ: AtomicUsize = AtomicUsize::new(0);

/// 在对象层造一个 commit：`parent` 的树（没有就是空树）+ `changes`。不碰工作区与真实索引。
fn commit_on(r: &Repo, parent: Option<&str>, changes: &[Ch], msg: &str) -> String {
    let wc = r.s();
    // 临时索引用绝对路径（W19），放在 .git 下，不进工作区
    let idx = r
        .dir
        .path()
        .join(".git")
        .join(format!("t-{}.index", SEQ.fetch_add(1, Ordering::Relaxed)));
    let idx_s = idx.to_string_lossy().to_string();
    let env = [("GIT_INDEX_FILE", idx_s.as_str())];
    match parent {
        Some(p) => run_git_env(&wc, &["read-tree", p], &env).unwrap(),
        None => run_git_env(&wc, &["read-tree", "--empty"], &env).unwrap(),
    };
    for ch in changes {
        match ch {
            Ch::Put(p, body) => {
                // --no-filters：内容要逐字节进对象，不受 autocrlf 影响
                let oid = run_git_stdin_env(
                    &wc,
                    &["hash-object", "-w", "--no-filters", "--stdin"],
                    body,
                    &[],
                )
                .unwrap()
                .trim()
                .to_string();
                run_git_env(
                    &wc,
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("100644,{oid},{p}"),
                    ],
                    &env,
                )
                .unwrap();
            }
            Ch::Del(p) => {
                run_git_env(&wc, &["update-index", "--force-remove", "--", p], &env).unwrap();
            }
        }
    }
    let tree = run_git_env(&wc, &["write-tree"], &env)
        .unwrap()
        .trim()
        .to_string();
    std::fs::remove_file(&idx).unwrap();
    let mut args = vec!["commit-tree", tree.as_str()];
    if let Some(p) = parent {
        args.push("-p");
        args.push(p);
    }
    args.push("-m");
    args.push(msg);
    r.git(&args)
}

const LOCAL_ONLY_MSG: &str = "L: 注释掉 log\n\nLocal-Only: true";

/// y4.sh 的文件：40 行，第 5、30 行是 `log("enter")`，第 6 行是 `work(1)`，其余是 `lineN`。
/// `repl` 替换某些行；`shift` 在最前面插 3 行。
fn y4(repl: &[(usize, &str)], shift: bool) -> String {
    let mut s = String::new();
    if shift {
        s.push_str("hdr1\nhdr2\nhdr3\n");
    }
    for n in 1..=40 {
        let base = match n {
            5 | 30 => LOG.to_string(),
            6 => "work(1)".to_string(),
            _ => format!("line{n}"),
        };
        let v = repl
            .iter()
            .find(|(k, _)| *k == n)
            .map(|(_, v)| v.to_string())
            .unwrap_or(base);
        s.push_str(&v);
        s.push('\n');
    }
    s
}

/// 20 行（第 n 行是 n），`repl` 替换、`del` 删除、`after` 在某行之后插一行，`head` 在最前面插几行。
fn numbered(
    repl: &[(usize, &str)],
    del: &[usize],
    after: &[(usize, &str)],
    head: &[&str],
) -> String {
    let mut s = String::new();
    for h in head {
        s.push_str(h);
        s.push('\n');
    }
    for n in 1..=20 {
        if !del.contains(&n) {
            match repl.iter().find(|(k, _)| *k == n) {
                Some((_, v)) => s.push_str(&format!("{v}\n")),
                None => s.push_str(&format!("{n}\n")),
            }
        }
        for (_, v) in after.iter().filter(|(k, _)| *k == n) {
            s.push_str(&format!("{v}\n"));
        }
    }
    s
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

/// (old_start, lines, verdict)
type Hunks = Vec<(u32, u32, LeakVerdict)>;
/// (场景名, NEW 里该文件的内容, 期望的 hunk 判定)
type Cases<'a> = Vec<(&'a str, String, Hunks)>;

/// 把结果压成 (路径, [(old_start, lines, verdict)])，便于整体断言。
fn shape(leaks: &[Leak]) -> Vec<(String, Hunks)> {
    leaks
        .iter()
        .map(|l| {
            (
                l.path.clone(),
                l.hunks
                    .iter()
                    .map(|h| (h.old_start, h.lines, h.verdict))
                    .collect(),
            )
        })
        .collect()
}

/// y4 的分支形状：B（旧基线）← L（Local-Only，注释第 5、30 行的 log）← Fe（功能，第 6 行改成
/// work(2)）。返回 (仓库, B, L, `commits_between(B, Fe)`)。
fn y4_branch() -> (Repo, String, String, Vec<ReplayCommit>) {
    let r = Repo::new();
    let b_text = y4(&[], false);
    let l_text = y4(&[(5, LOG_OFF), (30, LOG_OFF)], false);
    let fe_text = y4(&[(5, LOG_OFF), (6, "work(2)"), (30, LOG_OFF)], false);
    let b = commit_on(
        &r,
        None,
        &[Ch::Put(F, b_text.as_bytes()), Ch::Put(OTHER, b"o\n")],
        "B",
    );
    let l = commit_on(
        &r,
        Some(&b),
        &[Ch::Put(F, l_text.as_bytes())],
        LOCAL_ONLY_MSG,
    );
    let fe = commit_on(
        &r,
        Some(&l),
        &[Ch::Put(F, fe_text.as_bytes())],
        "F: line6 work(2)",
    );
    let commits = commits_between(&r.s(), &b, &fe, &CODES).unwrap();
    assert_eq!(commits.len(), 2);
    assert!(commits[0].local_only && !commits[1].local_only);
    (r, b, l, commits)
}

#[test]
fn leak_by_hunk_matches_w21_scenarios() {
    use LeakVerdict::Present;
    let (r, b, l, commits) = y4_branch();
    let w2 = (6, "work(2)");
    let c5 = (5, LOG_OFF);
    let c30 = (30, LOG_OFF);
    // (场景, NEW 里 f 的内容, 期望的 hunk 判定)。L 的两个 hunk 都是 `@@ -5 +5 @@`、`@@ -30 +30 @@`
    let cases: Cases = vec![
        (
            "只提交了功能改动（line6 与 line5 相邻）",
            y4(&[w2], false),
            vec![],
        ),
        ("泄漏 line5", y4(&[w2, c5], false), vec![(5, 1, Present)]),
        (
            "全部泄漏",
            y4(&[w2, c5, c30], false),
            vec![(5, 1, Present), (30, 1, Present)],
        ),
        (
            "只泄漏 line30",
            y4(&[w2, c30], false),
            vec![(30, 1, Present)],
        ),
        (
            "前面插入 3 行后泄漏 line5",
            y4(&[w2, c5], true),
            vec![(5, 1, Present)],
        ),
        (
            "前面插入 3 行后泄漏 line30（line5 不泄漏）",
            y4(&[w2, c30], true),
            vec![(30, 1, Present)],
        ),
        ("前面插入 3 行后只提交了功能改动", y4(&[w2], true), vec![]),
    ];
    for (name, new_text, want) in cases {
        let new = commit_on(&r, Some(&b), &[Ch::Put(F, new_text.as_bytes())], name);
        let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new).unwrap();
        if want.is_empty() {
            assert!(leaks.is_empty(), "{name}：期望没有泄漏，实际 {leaks:?}");
            continue;
        }
        assert_eq!(shape(&leaks), vec![(F.to_string(), want)], "{name}");
        let leak = &leaks[0];
        assert_eq!(leak.branch, "main", "{name}");
        assert_eq!(leak.commit, l, "{name}：点名的是 Local-Only commit");
        assert_eq!(leak.subject, "L: 注释掉 log", "{name}");
    }
}

#[test]
fn overlapping_earlier_hunk_that_changes_line_count_is_unknown() {
    // NEW 把第 4–5 行（2 行）改成 3 行，起点早于 L 的第 5 行：映射位置拿不准
    let (r, b, _, commits) = y4_branch();
    let mut text = y4(&[(6, "work(2)")], false);
    text = text.replacen(
        &format!("line4\n{LOG}\n"),
        &format!("LINE4\nx\n{LOG_OFF}\n"),
        1,
    );
    let new = commit_on(&r, Some(&b), &[Ch::Put(F, text.as_bytes())], "NEW");
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new).unwrap();
    assert_eq!(
        shape(&leaks),
        vec![(F.to_string(), vec![(5, 1, LeakVerdict::Unknown)])]
    );
}

#[test]
fn pure_insertion_and_deletion_hunks_are_mapped() {
    use LeakVerdict::{Present, Unknown};
    let r = Repo::new();
    let path = "Code/n.cs";
    let b = commit_on(
        &r,
        None,
        &[Ch::Put(path, numbered(&[], &[], &[], &[]).as_bytes())],
        "B",
    );
    // L：第 10 行之后插一行 DEBUG（`@@ -10,0 +11 @@`），删掉第 15 行（`@@ -15 +14,0 @@`）
    let l_text = numbered(&[], &[15], &[(10, "DEBUG")], &[]);
    let l = commit_on(
        &r,
        Some(&b),
        &[Ch::Put(path, l_text.as_bytes())],
        LOCAL_ONLY_MSG,
    );
    let commits = commits_between(&r.s(), &b, &l, &CODES).unwrap();
    let cases: Cases = vec![
        (
            "前面插 2 行后两处都带上了",
            numbered(&[], &[15], &[(10, "DEBUG")], &["h1", "h2"]),
            vec![(10, 0, Present), (15, 1, Present)],
        ),
        (
            "前面插 2 行、第 15 行被改成别的而不是删掉：删除拿不准，插入没带上",
            numbered(&[(15, "15x")], &[], &[], &["h1", "h2"]),
            vec![(15, 1, Unknown)],
        ),
        (
            "NEW 改的是第 12 行：都不重叠",
            numbered(&[(12, "12x")], &[], &[], &[]),
            vec![],
        ),
    ];
    for (name, new_text, want) in cases {
        let new = commit_on(&r, Some(&b), &[Ch::Put(path, new_text.as_bytes())], name);
        let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[path]), &new).unwrap();
        if want.is_empty() {
            assert!(leaks.is_empty(), "{name}：实际 {leaks:?}");
        } else {
            assert_eq!(shape(&leaks), vec![(path.to_string(), want)], "{name}");
        }
    }
}

#[test]
fn non_local_only_commits_are_ignored() {
    // 功能 commit Fe 的改动原样进了 NEW：这是正常提交，不是泄漏
    let (r, b, _, commits) = y4_branch();
    let new = commit_on(
        &r,
        Some(&b),
        &[Ch::Put(F, y4(&[(6, "work(2)")], false).as_bytes())],
        "NEW",
    );
    let only_feature: Vec<ReplayCommit> =
        commits.iter().filter(|c| !c.local_only).cloned().collect();
    assert_eq!(only_feature.len(), 1);
    let leaks = local_only_leaks(&r.s(), "main", &only_feature, &set(&[F]), &new).unwrap();
    assert!(leaks.is_empty(), "{leaks:?}");

    // 对照：同一个 NEW 再带上 L 的 line5，就要报出来——说明上面是因为 Fe 不是 Local-Only
    let new2 = commit_on(
        &r,
        Some(&b),
        &[Ch::Put(
            F,
            y4(&[(5, LOG_OFF), (6, "work(2)")], false).as_bytes(),
        )],
        "NEW2",
    );
    assert!(
        local_only_leaks(&r.s(), "main", &only_feature, &set(&[F]), &new2)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new2)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn paths_outside_changed_paths_are_ignored() {
    // L 的 line5 进了 NEW，但这次外部变更集合里没有 f（调用方只让看 OTHER）
    let (r, b, _, commits) = y4_branch();
    let new = commit_on(
        &r,
        Some(&b),
        &[
            Ch::Put(F, y4(&[(5, LOG_OFF)], false).as_bytes()),
            Ch::Put(OTHER, b"o2\n"),
        ],
        "NEW",
    );
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[OTHER]), &new).unwrap();
    assert!(leaks.is_empty(), "{leaks:?}");
    let empty = local_only_leaks(&r.s(), "main", &commits, &BTreeSet::new(), &new).unwrap();
    assert!(empty.is_empty());
}

#[test]
fn binary_change_on_both_sides_is_unknown() {
    let r = Repo::new();
    let b = commit_on(&r, None, &[Ch::Put(BIN, b"\x00\x01\x02bin")], "B");
    let l = commit_on(
        &r,
        Some(&b),
        &[Ch::Put(BIN, b"\x00\x01\x03bin")],
        LOCAL_ONLY_MSG,
    );
    let commits = commits_between(&r.s(), &b, &l, &CODES).unwrap();

    // 两侧都改了：按 hunk 比不了，整文件拿不准（old_start = 0、lines = 0 表示整个文件）
    let new = commit_on(&r, Some(&b), &[Ch::Put(BIN, b"\x00\x01\x03bin")], "NEW");
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[BIN]), &new).unwrap();
    assert_eq!(
        shape(&leaks),
        vec![(BIN.to_string(), vec![(0, 0, LeakVerdict::Unknown)])]
    );

    // 对照：NEW 里这个文件没动过（与 B 相同）→ 不可能泄漏
    let untouched = commit_on(&r, Some(&b), &[Ch::Put(OTHER, b"o\n")], "NEW2");
    let leaks =
        local_only_leaks(&r.s(), "main", &commits, &set(&[BIN, OTHER]), &untouched).unwrap();
    assert!(leaks.is_empty(), "{leaks:?}");
}

#[test]
fn deleted_in_both_is_present() {
    // L 删掉 f（本地不要这个文件），外部提交也把它删了：泄漏的是删除本身
    let (r, b, _, _) = y4_branch();
    let l = commit_on(&r, Some(&b), &[Ch::Del(F)], LOCAL_ONLY_MSG);
    let commits = commits_between(&r.s(), &b, &l, &CODES).unwrap();
    let new = commit_on(&r, Some(&b), &[Ch::Del(F)], "NEW");
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new).unwrap();
    assert_eq!(
        shape(&leaks),
        vec![(F.to_string(), vec![(0, 0, LeakVerdict::Present)])]
    );

    // 对照：L 删了，NEW 只是改了内容 → 删除没有上服务器
    let modified = commit_on(
        &r,
        Some(&b),
        &[Ch::Put(F, y4(&[(6, "work(2)")], false).as_bytes())],
        "NEW2",
    );
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &modified).unwrap();
    assert!(leaks.is_empty(), "{leaks:?}");
}

#[test]
fn path_deleted_in_new_is_absent() {
    // L 改了 f，NEW 把 f 删了：L 的内容不在 NEW 里
    let (r, b, _, commits) = y4_branch();
    let new = commit_on(&r, Some(&b), &[Ch::Del(F)], "NEW");
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new).unwrap();
    assert!(leaks.is_empty(), "{leaks:?}");
}

#[test]
fn unsubmitted_feature_below_local_only_maps_through_its_reverse_diff() {
    // 真实分支的形态：L 的父提交不是旧基线，而是一个还没提交到 SVN 的功能 commit（最前面插了
    // 3 行）。于是 B→NEW 带着这 3 行的反向删除，偏移是负的：B 的第 8 行对应 NEW 的第 5 行
    let r = Repo::new();
    let o = commit_on(&r, None, &[Ch::Put(F, y4(&[], false).as_bytes())], "O");
    let fe = commit_on(
        &r,
        Some(&o),
        &[Ch::Put(F, y4(&[], true).as_bytes())],
        "F: 文件头",
    );
    let l = commit_on(
        &r,
        Some(&fe),
        &[Ch::Put(
            F,
            y4(&[(5, LOG_OFF), (30, LOG_OFF)], true).as_bytes(),
        )],
        LOCAL_ONLY_MSG,
    );
    let commits = commits_between(&r.s(), &o, &l, &CODES).unwrap();
    assert_eq!(commits.len(), 2);

    // 外部只提交了 line5（NEW 接在旧基线上，没有那 3 行文件头）
    let new = commit_on(
        &r,
        Some(&o),
        &[Ch::Put(F, y4(&[(5, LOG_OFF)], false).as_bytes())],
        "NEW",
    );
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new).unwrap();
    assert_eq!(
        shape(&leaks),
        vec![(F.to_string(), vec![(8, 1, LeakVerdict::Present)])],
        "坐标是 B 的行号；第 30 行（B 的第 33 行）没有上去"
    );
    assert_eq!(leaks[0].commit, l);
}

#[test]
fn file_added_by_local_only_and_by_new_with_same_content_is_present() {
    // L 新增一个本地配置文件，外部提交也加了同样内容的同名文件
    let (r, b, _, _) = y4_branch();
    let cfg = "Code/local.cfg";
    let l = commit_on(&r, Some(&b), &[Ch::Put(cfg, b"debug=1\n")], LOCAL_ONLY_MSG);
    let commits = commits_between(&r.s(), &b, &l, &CODES).unwrap();
    let new = commit_on(&r, Some(&b), &[Ch::Put(cfg, b"debug=1\n")], "NEW");
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[cfg]), &new).unwrap();
    assert_eq!(
        shape(&leaks),
        vec![(cfg.to_string(), vec![(0, 0, LeakVerdict::Present)])]
    );
}

// —— Review 2：hunk 不逐字相等时的漏报 ——

/// 10 行，第 n 行是 `ln`。
fn ten() -> String {
    (1..=10).map(|i| format!("l{i}\n")).collect()
}

/// 只有一个文件、一个 Local-Only commit 的判定。
fn judge(b: &str, l: &str, n: &str) -> Hunks {
    let r = Repo::new();
    let base = commit_on(&r, None, &[Ch::Put(F, b.as_bytes())], "B");
    let lc = commit_on(&r, Some(&base), &[Ch::Put(F, l.as_bytes())], LOCAL_ONLY_MSG);
    let new = commit_on(&r, Some(&base), &[Ch::Put(F, n.as_bytes())], "NEW");
    let commits = commits_between(&r.s(), &base, &lc, &CODES).unwrap();
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new).unwrap();
    let hunks = match shape(&leaks).into_iter().next() {
        Some((_, hunks)) => hunks,
        None => Vec::new(),
    };
    // C1h Task 4：Check-commit 走的真实路径（N 是磁盘文件）与按对象判定必须同一结论。
    // 走 `local_only_leaks_on_disk` 而不是某个只有测试在调的函数（Review 2 第 1 条）
    let (dr, _) = disk_repo(b, l, Some(n));
    let on_disk = local_only_leaks_on_disk(&dr.s(), &[abs(&dr, F)]).unwrap();
    let on_disk = match shape(&on_disk).into_iter().next() {
        Some((_, hunks)) => hunks,
        None => Vec::new(),
    };
    assert_eq!(on_disk, hunks, "磁盘路径与 local_only_leaks 结论不一致");
    hunks
}

#[test]
fn disk_path_matches_local_only_leaks_on_w21_cases() {
    let b = y4(&[], false);
    let l = y4(&[(5, LOG_OFF), (30, LOG_OFF)], false);
    let w2 = (6, "work(2)");
    let c5 = (5, LOG_OFF);
    let c30 = (30, LOG_OFF);
    use LeakVerdict::Present;
    // `judge` 内部断言了磁盘路径与 local_only_leaks 结论一致；这里再钉住结论本身
    let cases: Vec<(&str, String, Hunks)> = vec![
        ("只提交了功能改动", y4(&[w2], false), vec![]),
        ("泄漏 line5", y4(&[w2, c5], false), vec![(5, 1, Present)]),
        (
            "全部泄漏",
            y4(&[w2, c5, c30], false),
            vec![(5, 1, Present), (30, 1, Present)],
        ),
        (
            "前面插入 3 行后泄漏 line30",
            y4(&[w2, c30], true),
            vec![(30, 1, Present)],
        ),
    ];
    for (name, n, want) in cases {
        assert_eq!(judge(&b, &l, &n), want, "{name}");
    }
}

/// 磁盘路径的边界形状。每一条都与按对象判定（`local_only_leaks`）对照过语义。
fn disk_shape(b: Option<&[u8]>, l: Option<&[u8]>, n: Option<&[u8]>) -> Hunks {
    let (r, _) = disk_repo_bytes(b, l, n);
    let leaks = local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    match shape(&leaks).into_iter().next() {
        Some((_, hunks)) => hunks,
        None => Vec::new(),
    }
}

#[test]
fn disk_equal_to_base_is_not_a_leak() {
    // 文本
    assert!(disk_shape(Some(b"a\n"), Some(b"x\n"), Some(b"a\n")).is_empty());
    // 二进制：按行比不了，但 N 与 B 完全相同就是没碰（`judge_path` 的 `n == b`）。
    // 少了这一步，Local-Only 改过、这次又原样提交的二进制文件会被判 Unknown 挡下（Review 2 第 1 条）
    assert!(disk_shape(Some(b"a\0"), Some(b"b\0"), Some(b"a\0")).is_empty());
    // L 新增、磁盘上也没有
    assert!(disk_shape(None, Some(b"log\n"), None).is_empty());
}

#[test]
fn disk_edge_shapes() {
    use LeakVerdict::{Present, Unknown};
    // L 删了文件、磁盘上也没有：删除泄漏
    assert_eq!(disk_shape(Some(b"a\n"), None, None), vec![(0, 0, Present)]);
    // L 删了、磁盘上只是改了：删除没上去
    assert!(disk_shape(Some(b"a\n"), None, Some(b"b\n")).is_empty());
    // 二进制（含 NUL）且都不同：比不了
    assert_eq!(
        disk_shape(Some(b"a\0"), Some(b"b\0"), Some(b"c\0")),
        vec![(0, 0, Unknown)]
    );
    // L 新增的文件：B 当空文件
    assert_eq!(
        disk_shape(None, Some(b"log\n"), Some(b"log\n")),
        vec![(0, 0, Present)]
    );
}

// —— C1h Task 4：Check-commit 拿磁盘上这一刻的内容当 N ——

/// B（`svn/base`）← L（Local-Only）← HEAD 在 main 上，工作区按 `disk` 写。返回 (仓库, L)。
fn disk_repo(b: &str, l: &str, disk: Option<&str>) -> (Repo, String) {
    disk_repo_bytes(
        Some(b.as_bytes()),
        Some(l.as_bytes()),
        disk.map(str::as_bytes),
    )
}

/// `None` 表示这一侧没有这个文件。
fn disk_repo_bytes(b: Option<&[u8]>, l: Option<&[u8]>, disk: Option<&[u8]>) -> (Repo, String) {
    let r = Repo::new();
    let mut base_changes = vec![Ch::Put(OTHER, b"o\n")];
    if let Some(b) = b {
        base_changes.push(Ch::Put(F, b));
    }
    let base = commit_on(&r, None, &base_changes, "B");
    let change = match l {
        Some(l) => Ch::Put(F, l),
        None => Ch::Del(F),
    };
    let lc = commit_on(&r, Some(&base), &[change], LOCAL_ONLY_MSG);
    r.git(&["update-ref", "refs/heads/svn/base", &base]);
    r.git(&["update-ref", "refs/heads/main", &lc]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    let f = r.dir.path().join(F);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(r.dir.path().join(OTHER), "o changed\n").unwrap();
    if let Some(d) = disk {
        std::fs::write(&f, d).unwrap();
    }
    (r, lc)
}

/// TortoiseSVN 给的绝对路径：正斜杠（H2）。
fn abs(r: &Repo, rel: &str) -> String {
    format!("{}/{rel}", r.s().replace('\\', "/"))
}

#[test]
fn restore_after_commit_with_patch_removed_is_not_a_leak() {
    // H5 的形状：20 行；L 改第 2 行；提交前用户删掉了第 2 行的补丁，只留第 18 行的功能改动
    let b: String = (1..=20).map(|i| format!("line {i:02}\r\n")).collect();
    let l = b.replace("line 02\r\n", "line 02 DEBUG_LOCAL_PATCH\r\n");
    let disk = b.replace("line 18\r\n", "line 18 FEATURE\r\n");
    let (r, _) = disk_repo(&b, &l, Some(&disk));
    let leaks = local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert!(leaks.is_empty(), "{leaks:?}");
}

#[test]
fn whole_file_commit_with_patch_is_present() {
    let b: String = (1..=20).map(|i| format!("line {i:02}\r\n")).collect();
    let l = b.replace("line 02\r\n", "line 02 DEBUG_LOCAL_PATCH\r\n");
    let disk = l.replace("line 18\r\n", "line 18 FEATURE\r\n");
    let (r, lc) = disk_repo(&b, &l, Some(&disk));
    let leaks = local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert_eq!(
        shape(&leaks),
        vec![(F.to_string(), vec![(2, 1, LeakVerdict::Present)])]
    );
    assert_eq!(
        (leaks[0].commit.as_str(), leaks[0].branch.as_str()),
        (lc.as_str(), "main")
    );
    assert_eq!(leaks[0].subject, "L: 注释掉 log");
}

#[test]
fn disk_check_ignores_paths_not_in_the_commit_or_not_touched_by_local_only() {
    let b = ten();
    let l = b.replace("l4\n", "log\n");
    let (r, _) = disk_repo(&b, &l, Some(&l));
    // F 带着补丁，但这次没勾 F，只勾了 OTHER（L 没碰它）
    assert!(local_only_leaks_on_disk(&r.s(), &[abs(&r, OTHER)])
        .unwrap()
        .is_empty());
    // 仓库外的路径
    assert!(
        local_only_leaks_on_disk(&r.s(), &["Z:/elsewhere/x.cs".to_string()])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn disk_check_matches_paths_case_insensitively() {
    let b = ten();
    let l = b.replace("l4\n", "log\n");
    let (r, _) = disk_repo(&b, &l, Some(&l));
    let upper = abs(&r, F).to_uppercase().replace("日志 F.CS", "日志 f.cs");
    assert_eq!(local_only_leaks_on_disk(&r.s(), &[upper]).unwrap().len(), 1);
}

#[test]
fn disk_check_without_svn_base_is_an_error() {
    let (r, _) = disk_repo(&ten(), &ten().replace("l4\n", "log\n"), None);
    r.git(&["update-ref", "-d", "refs/heads/svn/base"]);
    assert!(local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).is_err());
}

#[test]
fn leak_message_names_paths_subjects_and_the_way_out() {
    let b: String = (1..=20).map(|i| format!("line {i:02}\r\n")).collect();
    let l = b.replace("line 02\r\n", "line 02 DEBUG_LOCAL_PATCH\r\n");
    let (r, _) = disk_repo(&b, &l, Some(&l));
    let msg = leak_message(
        &local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap(),
        &|_| true,
    );
    assert!(msg.contains(F), "{msg}");
    assert!(msg.contains("L: 注释掉 log"), "{msg}");
    assert!(msg.contains("第 2 行"), "{msg}");
    assert_eq!(
        msg.lines().last(),
        Some("取消勾选这些文件，或用「提交后恢复」删掉这些改动再提交。")
    );
}

/// 线程代码页装不下中文时发的英文版（2026-11-11 使用报告）：内容与中文版逐条对应。
#[test]
fn leak_message_en_names_the_same_paths_lines_and_subjects() {
    let b: String = (1..=20).map(|i| format!("line {i:02}\r\n")).collect();
    let l = b.replace("line 02\r\n", "line 02 DEBUG_LOCAL_PATCH\r\n");
    let (r, _) = disk_repo(&b, &l, Some(&l));
    let msg = leak_message_en(
        &local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap(),
        &|_| true,
    );
    assert_eq!(
        msg,
        format!(
            "jkk: these files contain Local-Only patches; committing would upload them to the server:\n  \
             {F}: line 2 onward, from commit \"L: 注释掉 log\"\n    \
             +line 02 DEBUG_LOCAL_PATCH\n\
             Uncheck these files, or use \"Restore after commit\" to drop these changes before committing."
        )
    );
}

/// 使用报告 9.4：提示里只有「第 2 行起」，看不出是哪段改动。每个 hunk 下面附第一行改动。
#[test]
fn leak_message_shows_the_first_changed_line_under_each_hunk() {
    let b: String = (1..=20).map(|i| format!("line {i:02}\r\n")).collect();
    let l = b.replace("line 02\r\n", "line 02 DEBUG_LOCAL_PATCH\r\n");
    let (r, _) = disk_repo(&b, &l, Some(&l));
    let msg = leak_message(
        &local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap(),
        &|_| true,
    );
    let lines: Vec<&str> = msg.lines().collect();
    assert_eq!(
        lines[1..3],
        [
            format!("  {F}：第 2 行起，来自「L: 注释掉 log」").as_str(),
            "    +line 02 DEBUG_LOCAL_PATCH",
        ],
        "{msg}"
    );
}

/// 磁盘判定时每个 hunk 的预览；只有一个 leak。
fn disk_previews(b: &str, l: &str, disk: &str) -> Vec<Option<String>> {
    let (r, _) = disk_repo(b, l, Some(disk));
    let leaks = local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert_eq!(leaks.len(), 1, "{leaks:?}");
    leaks[0].hunks.iter().map(|h| h.preview.clone()).collect()
}

#[test]
fn preview_skips_indentation_and_blank_added_lines() {
    let b = ten();
    let l = b.replace("l4\n", "l4\n\n    \t---@class Klass\nmore\n");
    assert_eq!(
        disk_previews(&b, &l, &l),
        vec![Some("+---@class Klass".to_string())]
    );
}

#[test]
fn preview_of_a_pure_deletion_shows_the_removed_line() {
    let b = ten();
    let l = b.replace("l4\nl5\n", "");
    assert_eq!(disk_previews(&b, &l, &l), vec![Some("-l4".to_string())]);
}

#[test]
fn preview_is_cut_at_sixty_characters() {
    let b = ten();
    let long = "中".repeat(70);
    let l = b.replace("l4\n", &format!("{long}\r\n"));
    let want = format!("+{}…", "中".repeat(60));
    assert_eq!(disk_previews(&b, &l, &l), vec![Some(want)]);
}

/// SVN 混合仓库里常有 GBK 源文件。猜不了编码，宁可不给预览，也不发一串替换字符
/// （它们会让钩子提示在 936 下也装不下、退回英文版）。
#[test]
fn preview_of_non_utf8_content_is_omitted() {
    let b = ten();
    let mut l = b.clone().into_bytes();
    l.splice(3..3, [0xB5, 0xF7, 0xCA, 0xD4, b'\n']); // GBK「调试」
    let (r, _) = disk_repo_bytes(Some(b.as_bytes()), Some(&l), Some(&l));
    let leaks = local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert_eq!(leaks[0].hunks.len(), 1, "{leaks:?}");
    assert_eq!(leaks[0].hunks[0].preview, None);
    // 没有预览时消息里不多出空行
    assert_eq!(leak_message(&leaks, &|_| true).lines().count(), 3);
}

#[test]
fn whole_file_verdict_has_no_preview() {
    let (r, _) = disk_repo_bytes(Some(b"a\0b"), Some(b"a\0c"), Some(b"a\0c"));
    let leaks = local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert_eq!(leaks[0].hunks[0].preview, None, "{leaks:?}");
}

/// PR 158 review 第 1 条：VS 默认给 .cs 存 UTF-8 BOM，第 1 行的预览不能带着它（GBK 编不出来）。
#[test]
fn preview_drops_the_utf8_bom() {
    let b = "\u{FEFF}using A;\nl2\nl3\n";
    let l = "\u{FEFF}using B;\nl2\nl3\n";
    assert_eq!(disk_previews(b, l, l), vec![Some("+using B;".to_string())]);
}

/// 第 2 条：把一行改成空行时 `+` 那边没东西可看，退到被换掉的那行。
#[test]
fn preview_of_a_line_blanked_out_shows_the_old_line() {
    let b = ten();
    let l = b.replace("l4\n", "\n");
    assert_eq!(disk_previews(&b, &l, &l), vec![Some("-l4".to_string())]);
}

#[test]
fn preview_of_inserted_blank_lines_is_omitted() {
    let b = ten();
    let l = b.replace("l4\n", "l4\n\n  \n");
    assert_eq!(disk_previews(&b, &l, &l), vec![None]);
}

#[test]
fn preview_at_the_edges_of_the_file() {
    let b = ten();
    // 删第 1 行
    let l = b.replacen("l1\n", "", 1);
    assert_eq!(disk_previews(&b, &l, &l), vec![Some("-l1".to_string())]);
    // 开头插入（old_start = 0）
    let l = format!("top\n{b}");
    assert_eq!(disk_previews(&b, &l, &l), vec![Some("+top".to_string())]);
    // 没有结尾换行的最后一行被删
    let b = "a\nb\nc";
    let l = "a\nb\n";
    assert_eq!(disk_previews(b, l, l), vec![Some("-c".to_string())]);
}

/// 第 4 条：只有 CR 换行的文件整个是一「行」，里面的 `\r` 不能原样进 stderr。
#[test]
fn preview_replaces_control_characters() {
    let b = "x\ry\r";
    let l = "x\rz\r";
    assert_eq!(disk_previews(b, l, l), vec![Some("+x z".to_string())]);
}

/// 跟进走的是树里的 L 与 NEW（`local_only_leaks`），不只是钩子的磁盘路径。
#[test]
fn follow_side_leaks_carry_the_preview_too() {
    let r = Repo::new();
    let b = ten();
    let l = b.replace("l4\n", "l4 DEBUG\n");
    let base = commit_on(&r, None, &[Ch::Put(F, b.as_bytes())], "B");
    let lc = commit_on(&r, Some(&base), &[Ch::Put(F, l.as_bytes())], LOCAL_ONLY_MSG);
    let new = commit_on(&r, Some(&base), &[Ch::Put(F, l.as_bytes())], "NEW");
    let commits = commits_between(&r.s(), &base, &lc, &CODES).unwrap();
    let leaks = local_only_leaks(&r.s(), "main", &commits, &set(&[F]), &new).unwrap();
    assert_eq!(leaks[0].hunks[0].preview.as_deref(), Some("+l4 DEBUG"));
}

#[test]
fn rejected_previews_are_left_out_of_both_messages() {
    let b = ten();
    let l = b.replace("l4\n", "l4 DEBUG\n");
    let (r, _) = disk_repo(&b, &l, Some(&l));
    let leaks = local_only_leaks_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    for msg in [
        leak_message(&leaks, &|_| false),
        leak_message_en(&leaks, &|_| false),
    ] {
        assert!(!msg.contains("DEBUG"), "{msg}");
        assert_eq!(msg.lines().count(), 3, "{msg}");
    }
}

#[test]
fn leak_inserted_at_the_same_point_as_a_feature_line_is_present() {
    // 探针 a：同一点插入，NEW 的 hunk 是 feature + log，映射位置上是 feature
    let b = ten();
    let l = b.replace("l4\n", "l4\nlog\n");
    let n = b.replace("l4\n", "l4\nfeature\nlog\n");
    assert_eq!(judge(&b, &l, &n), vec![(4, 0, LeakVerdict::Present)]);
}

#[test]
fn leak_below_a_line_added_in_the_same_hunk_is_present() {
    // 探针 b：`l5→//l5` 对 `feature` + `//l5`
    let b = ten();
    let l = b.replace("l5\n", "//l5\n");
    let n = b.replace("l5\n", "feature\n//l5\n");
    assert_eq!(judge(&b, &l, &n), vec![(5, 1, LeakVerdict::Present)]);
}

#[test]
fn half_a_hunk_on_the_server_is_unknown() {
    // 探针 c：一个 hunk 改 l5、l6，只有 //l6 上了服务器
    let b = ten();
    let l = b.replace("l5\nl6\n", "//l5\n//l6\n");
    let n = b.replace("l6\n", "//l6\n");
    assert_eq!(judge(&b, &l, &n), vec![(5, 2, LeakVerdict::Unknown)]);
}

#[test]
fn same_hunk_with_none_of_the_local_lines_is_absent() {
    // 反例：NEW 改的是同一行，内容完全是别的
    let b = ten();
    let l = b.replace("l5\n", "//l5\n");
    assert_eq!(judge(&b, &l, &b.replace("l5\n", "l5-feature\n")), vec![]);
    assert_eq!(
        judge(&b, &l, &b.replace("l5\n", "feature1\nfeature2\n")),
        vec![]
    );
    // 同一点插入、内容不同
    let l = b.replace("l4\n", "l4\nlog\n");
    assert_eq!(judge(&b, &l, &b.replace("l4\n", "l4\nfeature\n")), vec![]);
}

#[test]
fn repeated_local_lines_are_counted_not_just_seen() {
    // L 的 `+` 行有两条相同的，NEW 只带上去一条：是半个 hunk，不是全部
    let b = ten();
    let l = b.replace("l5\n", "x\nx\n");
    let n = b.replace("l5\n", "x\nfeature\nfeature2\n");
    assert_eq!(judge(&b, &l, &n), vec![(5, 1, LeakVerdict::Unknown)]);
}

#[test]
fn insertion_right_below_a_changed_line_is_compared() {
    // L 在 l4 之后插 log，提交时 l4 也改了：B→NEW 是一个 `@@ -4 +4,2 @@`，在 B 里止于插入点。
    // 「在前面」的 hunk 不能挡住「碰到边界算重叠」
    let b = ten();
    let l = b.replace("l4\n", "l4\nlog\n");
    let n = b.replace("l4\n", "l4-feature\nlog\n");
    assert_eq!(judge(&b, &l, &n), vec![(4, 0, LeakVerdict::Present)]);
    // 反例：同一个形状，插进来的不是 log
    assert_eq!(
        judge(&b, &l, &b.replace("l4\n", "l4-feature\nother\n")),
        vec![]
    );
}

#[test]
fn line_inserted_right_above_a_local_hunk_still_shifts_the_mapping() {
    // NEW 紧贴 h 上方纯插入：既要算偏移，也要算重叠。第一条 l5 原样留着、L 的行插在它上面
    let b = ten();
    let l = b.replace("l5\n", "//l5\n");
    assert_eq!(
        judge(&b, &l, &b.replace("l5\n", "//l5\nl5\n")),
        vec![(5, 1, LeakVerdict::Present)]
    );
    assert_eq!(judge(&b, &l, &b.replace("l5\n", "feature\nl5\n")), vec![]);
}

#[test]
fn pure_deletion_next_to_an_insertion_is_not_a_leak() {
    // L 删 l5。NEW 只在 l5 上方 / 下方插一行：这几行还在，不重叠
    let b = ten();
    let l = b.replace("l5\n", "");
    assert_eq!(judge(&b, &l, &b.replace("l5\n", "x\nl5\n")), vec![]);
    assert_eq!(judge(&b, &l, &b.replace("l5\n", "l5\nx\n")), vec![]);
}

#[test]
fn trailing_newline_is_not_part_of_the_comparison() {
    // L 的行在文件末尾没有换行，上了服务器之后后面又接了内容
    let b = "l1\nl2\n";
    let l = "l1\nl2\nlog";
    let n = "l1\nl2\nfeature\nlog\n";
    assert_eq!(judge(b, l, n), vec![(2, 0, LeakVerdict::Present)]);
}

// ── 暂存是否已在 NEW 里（方案 C）：判据比泄漏严，误判成「在」会把真丢的暂存藏起来 ──

fn tally(base: &str, staged: &str, new: &str) -> (usize, usize) {
    let t = app_lib::engine::svn_leak::stage_hunks_in_new(
        base.as_bytes(),
        staged.as_bytes(),
        new.as_bytes(),
    )
    .unwrap();
    (t.present, t.total)
}

#[test]
fn stage_change_already_in_new_counts_even_when_new_changed_more_around_it() {
    // 使用报告第 4 节的形状：暂存加了几条，SVN 在同一片加了这几条，还多加了别的
    let base = "k1\nk2\nk3\n";
    let staged = "k1\na\nb\nk2\nk3\n";
    let new = "k1\nz\na\nb\nc\nk2\nk3\n";
    assert_eq!(tally(base, staged, new), (1, 1));
}

#[test]
fn stage_lines_scattered_in_new_do_not_count() {
    // 泄漏判定按条去找，这里要求连续、按顺序：a 和 b 都在，但中间隔着别的
    let base = "k1\nk2\n";
    let staged = "k1\na\nb\nk2\n";
    let new = "k1\na\nx\nb\nk2\n";
    assert_eq!(tally(base, staged, new), (0, 1));
}

#[test]
fn stage_lines_only_elsewhere_in_the_file_do_not_count() {
    // `end` 到处都是：NEW 在文件别处也加了，但暂存那一片 NEW 改成了别的
    let base = "f\nk1\ng\nk2\n";
    let staged = "f\nend\nk1\ng\nk2\n";
    let new = "f\nother\nk1\ng\nend\nk2\n";
    assert_eq!(tally(base, staged, new), (0, 1));
}

#[test]
fn stage_deletion_must_also_be_in_new() {
    // 暂存把 old 换成 a；NEW 加了 a，却还留着 old
    let base = "k1\nold\nk2\n";
    let staged = "k1\na\nk2\n";
    assert_eq!(tally(base, staged, "k1\na\nold\nk2\n"), (0, 1));
    // 删除也在了才算
    assert_eq!(tally(base, staged, "k1\na\nb\nk2\n"), (1, 1));
}

#[test]
fn two_stage_hunks_cannot_share_one_new_change() {
    // 独立 review M1：暂存在两处各加了 foo，NEW 只在一处加了。两处都去同一段 NEW 里找，
    // 同一行被认领两次，就成了「全在」
    let base = "k1\nk2\nk3\n";
    let staged = "k1\nfoo\nk2\nfoo\nk3\n";
    let new = "k1\nfoo\nK2\nk3\n";
    assert_eq!(tally(base, staged, new), (0, 2));
}

#[test]
fn stage_of_a_file_new_also_added_is_judged_against_an_empty_base() {
    assert_eq!(tally("", "a\nb\n", "a\nb\n"), (1, 1));
    assert_eq!(tally("", "a\nb\n", "z\na\nb\n"), (1, 1));
    assert_eq!(tally("", "a\nb\n", "a\nx\n"), (0, 1));
}

#[test]
fn stage_deletions_at_the_start_and_end_of_the_file() {
    let base = "1\n2\n3\n";
    // 暂存删掉第 1 行：NEW 也删了才算
    assert_eq!(tally(base, "2\n3\n", "2\n3x\n"), (1, 1));
    assert_eq!(tally(base, "2\n3\n", "1\n2\n3x\n"), (0, 1));
    // 暂存删掉最后一行
    assert_eq!(tally(base, "1\n2\n", "1x\n2\n3\n"), (0, 1));
    assert_eq!(
        tally(base, "1\n2\n", "1x\n2\n"),
        (1, 1),
        "NEW 也删了第 3 行"
    );
    assert_eq!(tally(base, "1\n2\n", "1\n2\n4\n"), (1, 1));
}

#[test]
fn stage_last_line_without_newline_is_compared_with_its_line_ending() {
    // 行尾也比：暂存末行没换行、NEW 有，算不在（宁可多报）
    assert_eq!(tally("1\n", "1\nend", "1\nend\nmore\n"), (0, 1));
    assert_eq!(tally("1\n", "1\nend", "1\nend"), (1, 1));
}

#[test]
fn stage_hunks_untouched_by_new_are_not_in_new() {
    let base = "1\n2\n3\n4\n5\n6\n";
    let staged = "one\n2\n3\n4\nfive\n6\n";
    let new = "one\ntwo\n3\n4\n5\n6\n";
    assert_eq!(tally(base, staged, new), (1, 2));
}

// ── 抵消掉的 Local-Only Revert：Revert 加回的行服务器上本来就有，不是泄漏 ──

/// 给纯 git 仓库配一个最小的 svn 工作副本：BASE 里只有 `path`，内容是 `content`（`None` 是没有它）。
/// 认定抵消要看 SVN BASE，读不到就照旧报。真工作副本上的用例在 `svn_follow_hooks.rs`。
fn fake_svn_base(r: &Repo, path: &str, content: Option<&[u8]>) {
    let svn = r.dir.path().join(".svn");
    std::fs::create_dir_all(svn.join("pristine/ab")).unwrap();
    let db = rusqlite::Connection::open(svn.join("wc.db")).unwrap();
    db.execute_batch(
        "PRAGMA user_version = 31; \
         CREATE TABLE NODES (local_relpath TEXT, op_depth INTEGER, presence TEXT, checksum TEXT);",
    )
    .unwrap();
    if let Some(content) = content {
        let sha1 = format!("ab{}", "0".repeat(38)); // 读的一方按名字找，不核对散列
        std::fs::write(svn.join(format!("pristine/ab/{sha1}.svn-base")), content).unwrap();
        db.execute(
            "INSERT INTO NODES VALUES (?1, 0, 'normal', ?2)",
            [path, &format!("$sha1${sha1}")],
        )
        .unwrap();
    }
}

/// S（`svn/base`）← `chain` 依次提交 ← HEAD，磁盘上是 `n`。返回 (泄漏, 认定抵消掉的)，每条是
/// (commit 在 `chain` 里的下标, hunk 判定)。
type Judged = Vec<(usize, Hunks)>;
fn judge_chain(
    s: Option<&[u8]>,
    chain: &[(Option<&[u8]>, &str)],
    n: Option<&[u8]>,
) -> (Judged, Judged) {
    let r = Repo::new();
    let mut first = vec![Ch::Put(OTHER, b"o\n".as_slice())];
    if let Some(s) = s {
        first.push(Ch::Put(F, s));
    }
    let base = commit_on(&r, None, &first, "S");
    let mut head = base.clone();
    let mut oids = Vec::new();
    for (text, msg) in chain {
        let ch = match text {
            Some(t) => Ch::Put(F, t),
            None => Ch::Del(F),
        };
        head = commit_on(&r, Some(&head), &[ch], msg);
        oids.push(head.clone());
    }
    r.git(&["update-ref", "refs/heads/svn/base", &base]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    let f = r.dir.path().join(F);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    if let Some(n) = n {
        std::fs::write(&f, n).unwrap();
    }
    fake_svn_base(&r, F, s);
    let got = check_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    let by = |leaks: &[Leak]| -> Judged {
        leaks
            .iter()
            .zip(shape(leaks))
            .map(|(l, (_, hunks))| (oids.iter().position(|o| *o == l.commit).unwrap(), hunks))
            .collect()
    };
    (by(&got.leaks), by(&got.cleared))
}

/// 全是文本的 [`judge_chain`]，只要泄漏那一半。
fn leaks_of(s: &str, chain: &[(&str, &str)], n: &str) -> Judged {
    let chain: Vec<(Option<&[u8]>, &str)> = chain
        .iter()
        .map(|(t, m)| (Some(t.as_bytes()), *m))
        .collect();
    judge_chain(Some(s.as_bytes()), &chain, Some(n.as_bytes())).0
}

const REVERT_MSG: &str = "Revert \"L: 注释掉 log\"\n\nLocal-Only: true";
const FEATURE_MSG: &str = "F: 功能";

#[test]
fn local_only_revert_is_cleared_not_leaked() {
    use LeakVerdict::Present;
    let s = y4(&[], false);
    let l = y4(&[(5, LOG_OFF), (30, LOG_OFF)], false);
    let chain: [(Option<&[u8]>, &str); 2] = [
        (Some(l.as_bytes()), LOCAL_ONLY_MSG),
        (Some(s.as_bytes()), REVERT_MSG),
    ];
    for (name, n, at) in [
        ("功能改在别处", y4(&[(20, "feature")], false), [5, 30]),
        ("功能改在紧邻的一行", y4(&[(6, "work(2)")], false), [5, 30]),
        ("最前面插了 3 行", y4(&[], true), [5, 30]),
    ] {
        let (leaks, cleared) = judge_chain(Some(s.as_bytes()), &chain, Some(n.as_bytes()));
        assert_eq!(leaks, vec![], "{name}");
        // 单看 hunk 会报的那些记在 cleared 里，交给跟进
        let want = at.iter().map(|a| (*a, 1, Present)).collect();
        assert_eq!(cleared, vec![(1, want)], "{name}");
    }
}

#[test]
fn revert_after_feature_commits_in_the_same_file_is_cleared() {
    let s = y4(&[], false);
    let l = y4(&[(5, LOG_OFF), (30, LOG_OFF)], false);
    let f1 = y4(&[(5, LOG_OFF), (20, "f1"), (30, LOG_OFF)], false);
    let f2 = y4(
        &[(5, LOG_OFF), (20, "f1"), (30, LOG_OFF), (38, "f2")],
        false,
    );
    let rv = y4(&[(20, "f1"), (38, "f2")], false);
    let chain = [
        (l.as_str(), LOCAL_ONLY_MSG),
        (&f1, FEATURE_MSG),
        (&f2, FEATURE_MSG),
        (&rv, REVERT_MSG),
    ];
    assert_eq!(leaks_of(&s, &chain, &rv), vec![]);
}

#[test]
fn reverted_insertion_deletion_and_two_patches_at_once_are_cleared() {
    let s = numbered(&[], &[], &[], &[]);
    let l1 = numbered(&[], &[], &[(10, "DEBUG")], &[]);
    let l2 = numbered(&[], &[15], &[(10, "DEBUG")], &[]);
    let n = numbered(&[(3, "feature")], &[], &[], &[]);
    // 一个提交里一插一删
    let chain = [(l2.as_str(), LOCAL_ONLY_MSG), (&s, REVERT_MSG)];
    assert_eq!(leaks_of(&s, &chain, &n), vec![]);
    // 两个补丁合在一起撤掉
    let chain = [
        (l1.as_str(), LOCAL_ONLY_MSG),
        (&l2, LOCAL_ONLY_MSG),
        (&s, REVERT_MSG),
    ];
    assert_eq!(leaks_of(&s, &chain, &n), vec![]);
}

#[test]
fn reverted_binary_change_and_file_deletion_are_cleared() {
    // 二进制：Revert 抵消了 L；L 自己仍然拿不准，提交上去的既不是基线也不是 L
    let (leaks, _) = judge_chain(
        Some(b"a\0"),
        &[(Some(b"b\0"), LOCAL_ONLY_MSG), (Some(b"a\0"), REVERT_MSG)],
        Some(b"c\0"),
    );
    assert_eq!(leaks, vec![(0, vec![(0, 0, LeakVerdict::Unknown)])]);
    let (leaks, _) = judge_chain(
        Some(b"a\nend\n"),
        &[(None, LOCAL_ONLY_MSG), (Some(b"a\nend\n"), REVERT_MSG)],
        Some(b"a\nend\nfeature\nend\n"),
    );
    assert_eq!(leaks, vec![]);
}

#[test]
fn patch_put_back_on_disk_after_the_revert_is_present() {
    // Revert 抵消了，但补丁又出现在磁盘上：L 自己照报
    let s = y4(&[], false);
    let l = y4(&[(5, LOG_OFF)], false);
    let chain = [(l.as_str(), LOCAL_ONLY_MSG), (&s, REVERT_MSG)];
    assert_eq!(
        leaks_of(&s, &chain, &y4(&[(5, LOG_OFF), (20, "feature")], false)),
        vec![(0, vec![(5, 1, LeakVerdict::Present)])]
    );
}

#[test]
fn partial_revert_is_still_reported() {
    use LeakVerdict::Present;
    // 只撤了第 5 行：不是正好抵消，两处都照报。第 5 行那条是已知的多报，方向安全
    let s = y4(&[], false);
    let l = y4(&[(5, LOG_OFF), (30, LOG_OFF)], false);
    let rv = y4(&[(30, LOG_OFF)], false);
    let chain = [(l.as_str(), LOCAL_ONLY_MSG), (&rv, REVERT_MSG)];
    assert_eq!(
        leaks_of(&s, &chain, &rv),
        vec![(0, vec![(30, 1, Present)]), (1, vec![(5, 1, Present)])]
    );
}

#[test]
fn local_only_commits_that_are_not_exact_reverts_still_leak() {
    use LeakVerdict::Present;
    let s = ten();
    let sub = |a: &str, b: &str| s.replace(a, b);
    let del = sub("l5\n", "");
    let x = sub("l5\n", "l5\nX\n");
    let logs = "log()\nlog()\nlog()\nz\nq\n";
    type Case<'a> = (&'a str, &'a str, Vec<(String, &'a str)>, String, Judged);
    let cases: Vec<Case> = vec![
        (
            "改写过再删掉",
            &s,
            vec![
                (sub("l5\n", "//l5\n"), LOCAL_ONLY_MSG),
                (del.clone(), LOCAL_ONLY_MSG),
            ],
            del.clone(),
            vec![(1, vec![(5, 1, Present)])],
        ),
        (
            "把功能改回基线，功能可能已经在 SVN 上",
            &s,
            vec![
                (sub("l5\n", "l5(2)\n"), FEATURE_MSG),
                (s.clone(), LOCAL_ONLY_MSG),
            ],
            sub("l9\n", "l9 feature\n"),
            vec![(1, vec![(5, 1, Present)])],
        ),
        (
            "分两步撤销功能",
            &s,
            vec![
                (x.clone(), FEATURE_MSG),
                (sub("l5\n", "l5\n//X\n"), LOCAL_ONLY_MSG),
                (s.clone(), LOCAL_ONLY_MSG),
            ],
            sub("l9\n", "l9 feature\n"),
            vec![(2, vec![(6, 1, Present)])],
        ),
        (
            "补丁抵消之后，同样的内容又作为功能提交，再撤销它：一个补丁只抵消一次",
            &s,
            vec![
                (x.clone(), LOCAL_ONLY_MSG),
                (s.clone(), REVERT_MSG),
                (x.clone(), FEATURE_MSG),
                (s.clone(), LOCAL_ONLY_MSG),
            ],
            sub("l9\n", "l9 feature\n"),
            vec![(3, vec![(6, 1, Present)])],
        ),
        (
            "块挪到别处加回来",
            "h\nx1\nx2\nx3\nm\nt\n",
            vec![
                ("h\nm\nt\n".to_string(), LOCAL_ONLY_MSG),
                ("h\nm\nx1\nx2\nx3\nt\n".to_string(), LOCAL_ONLY_MSG),
            ],
            "h\nm\nx1\nx2\nx3\nt\n".to_string(),
            vec![(1, vec![(2, 0, Present)])],
        ),
        (
            "相同的行连成一片，另有一处同样的插入",
            logs,
            vec![
                (
                    "//log()\nlog()\nlog()\nz\n//log()\nq\n".to_string(),
                    LOCAL_ONLY_MSG,
                ),
                ("log()\nlog()\nz\n//log()\nq\n".to_string(), LOCAL_ONLY_MSG),
            ],
            "log()\nlog()\nz\nq\n".to_string(),
            vec![(1, vec![(1, 1, Present)])],
        ),
    ];
    for (name, s, chain, n, want) in cases {
        let chain: Vec<(&str, &str)> = chain.iter().map(|(t, m)| (t.as_str(), *m)).collect();
        assert_eq!(leaks_of(s, &chain, &n), want, "{name}");
    }
}

#[test]
fn check_on_disk_writes_nothing_to_the_repository() {
    // 重演用的合并在内存里做：对象库里不能多出东西
    let s = y4(&[], false);
    let r = Repo::new();
    let base = commit_on(&r, None, &[Ch::Put(F, s.as_bytes())], "S");
    let texts = [
        (y4(&[(5, LOG_OFF)], false), LOCAL_ONLY_MSG),
        (y4(&[(5, LOG_OFF), (20, "f")], false), FEATURE_MSG),
        (y4(&[(20, "f")], false), REVERT_MSG),
    ];
    let mut head = base.clone();
    for (t, m) in &texts {
        head = commit_on(&r, Some(&head), &[Ch::Put(F, t.as_bytes())], m);
    }
    r.git(&["update-ref", "refs/heads/svn/base", &base]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::create_dir_all(r.dir.path().join("Code")).unwrap();
    let disk = y4(&[(20, "f"), (38, "g")], false);
    std::fs::write(r.dir.path().join(F), disk).unwrap();
    fake_svn_base(&r, F, Some(s.as_bytes()));
    let before = r.git(&["count-objects", "-v"]);
    let got = check_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert_eq!((got.leaks.len(), got.cleared.len()), (0, 1));
    assert_eq!(r.git(&["count-objects", "-v"]), before);
}

#[test]
fn unrelated_baseline_still_reports_instead_of_failing() {
    // 钩子出错是放行的：算不出分叉点只能让 Revert 照旧报，不能让整个检查出错
    let s = y4(&[], false);
    let l = y4(&[(5, LOG_OFF)], false);
    let r = Repo::new();
    let root = commit_on(&r, None, &[Ch::Put(F, s.as_bytes())], "root");
    let patch = commit_on(&r, Some(&root), &[Ch::Put(F, l.as_bytes())], LOCAL_ONLY_MSG);
    let head = commit_on(&r, Some(&patch), &[Ch::Put(F, s.as_bytes())], REVERT_MSG);
    let other = commit_on(&r, None, &[Ch::Put(F, s.as_bytes())], "另一段历史");
    r.git(&["update-ref", "refs/heads/svn/base", &other]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::create_dir_all(r.dir.path().join("Code")).unwrap();
    std::fs::write(r.dir.path().join(F), y4(&[(20, "feature")], false)).unwrap();
    fake_svn_base(&r, F, Some(s.as_bytes()));
    let got = check_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert_eq!((got.leaks.len(), got.cleared.len()), (1, 0));
    assert_eq!(got.leaks[0].commit, head);
}

#[test]
fn reverting_several_patches_at_once_works_next_to_other_local_only_commits() {
    let with = |repl: &[(usize, &str)]| y4(repl, false);
    let s = with(&[]);
    let n = with(&[(20, "feature")]);
    let (a, b, p) = ((5, LOG_OFF), (30, LOG_OFF), (38, "permanent"));
    // A1、撤销 A1、A2、A3、一次撤掉 A2 和 A3
    let texts = [with(&[a]), s.clone(), with(&[a]), with(&[a, b]), s.clone()];
    let msgs = [
        LOCAL_ONLY_MSG,
        REVERT_MSG,
        LOCAL_ONLY_MSG,
        LOCAL_ONLY_MSG,
        REVERT_MSG,
    ];
    let chain: Vec<(&str, &str)> = texts.iter().map(String::as_str).zip(msgs).collect();
    assert_eq!(leaks_of(&s, &chain, &n), vec![]);
    // 前面还有一个一直留着的补丁 P，磁盘上已经去掉
    let texts = [with(&[p]), with(&[a, p]), with(&[a, b, p]), with(&[p])];
    let msgs = [LOCAL_ONLY_MSG, LOCAL_ONLY_MSG, LOCAL_ONLY_MSG, REVERT_MSG];
    let chain: Vec<(&str, &str)> = texts.iter().map(String::as_str).zip(msgs).collect();
    assert_eq!(leaks_of(&s, &chain, &n), vec![]);
}

/// 从对象库里删掉一个对象，模拟读不出来。
fn lose_blob(r: &Repo, spec: &str) {
    let oid = r.git(&["rev-parse", spec]);
    let p = r
        .dir
        .path()
        .join(".git/objects")
        .join(&oid[..2])
        .join(&oid[2..]);
    let mut perm = std::fs::metadata(&p).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)] // 临时仓库里的对象，删之前去掉只读
    perm.set_readonly(false);
    std::fs::set_permissions(&p, perm).unwrap();
    std::fs::remove_file(&p).unwrap();
}

#[test]
fn unreadable_history_reports_the_revert_instead_of_failing() {
    // 钩子出错是放行的：认 Revert 时读不出中间某个功能提交，不能连累别的文件的检查
    let s = y4(&[], false);
    let f1 = y4(&[(5, LOG_OFF), (20, "f1")], false);
    let f2 = y4(&[(5, LOG_OFF), (20, "f2")], false);
    let r = Repo::new();
    let base = commit_on(
        &r,
        None,
        &[Ch::Put(F, s.as_bytes()), Ch::Put(OTHER, b"o\n")],
        "S",
    );
    let patch = y4(&[(5, LOG_OFF)], false);
    let a = commit_on(
        &r,
        Some(&base),
        &[Ch::Put(F, patch.as_bytes()), Ch::Put(OTHER, b"debug\n")],
        LOCAL_ONLY_MSG,
    );
    let c1 = commit_on(&r, Some(&a), &[Ch::Put(F, f1.as_bytes())], FEATURE_MSG);
    let c2 = commit_on(&r, Some(&c1), &[Ch::Put(F, f2.as_bytes())], FEATURE_MSG);
    let done = y4(&[(20, "f2")], false);
    let head = commit_on(&r, Some(&c2), &[Ch::Put(F, done.as_bytes())], REVERT_MSG);
    r.git(&["update-ref", "refs/heads/svn/base", &base]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::create_dir_all(r.dir.path().join("Code")).unwrap();
    std::fs::write(r.dir.path().join(F), &done).unwrap();
    std::fs::write(r.dir.path().join(OTHER), "debug\n").unwrap();
    fake_svn_base(&r, F, Some(s.as_bytes()));
    let paths = [abs(&r, F), abs(&r, OTHER)];
    let of = |c: &[Leak]| c.iter().map(|l| l.path.clone()).collect::<Vec<_>>();
    // 对照：读得出来时只报 OTHER 上真的补丁
    let ok = check_on_disk(&r.s(), &paths).unwrap();
    assert_eq!(of(&ok.leaks), vec![OTHER.to_string()]);
    lose_blob(&r, &format!("{c1}:{F}"));
    let got = check_on_disk(&r.s(), &paths).unwrap();
    assert_eq!(of(&got.leaks), vec![OTHER.to_string(), F.to_string()]);
    assert!(got.cleared.is_empty());
}

#[test]
fn feature_history_is_not_read_when_nothing_looks_like_a_leak() {
    // 勾选的文件没有 Local-Only 改动时，历史里的内容（可能是上百 MB 的美术文件）一个都不读：
    // 拿一个读不出来的对象来证明
    let r = Repo::new();
    let base = commit_on(&r, None, &[Ch::Put(BIN, b"v0\0"), Ch::Put(F, b"a\n")], "S");
    let l = commit_on(&r, Some(&base), &[Ch::Put(F, b"log\n")], LOCAL_ONLY_MSG);
    let head = commit_on(&r, Some(&l), &[Ch::Put(BIN, b"v1\0")], FEATURE_MSG);
    r.git(&["update-ref", "refs/heads/svn/base", &base]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    lose_blob(&r, &format!("{head}:{BIN}"));
    let got = check_on_disk(&r.s(), &[abs(&r, BIN)]).unwrap();
    assert!(got.leaks.is_empty() && got.cleared.is_empty());
}

#[test]
fn many_unrelated_local_only_commits_do_not_blow_up_the_check() {
    // 30 个一直留着的补丁与 30 个功能提交交替，没有一个是 Revert：不该一个个去重演。
    // 逐个重演是历史长度的三次方，约一万次整文件合并
    let text = |k: usize| -> String {
        (0..6000)
            .map(|i| format!("line{i} v{}\n", usize::from(i % 100 == 0 && i / 100 < k)))
            .collect()
    };
    let r = Repo::new();
    let base = commit_on(&r, None, &[Ch::Put(F, text(0).as_bytes())], "S");
    let mut head = base.clone();
    for k in 1..=60 {
        let msg = if k % 2 == 1 {
            LOCAL_ONLY_MSG
        } else {
            FEATURE_MSG
        };
        head = commit_on(&r, Some(&head), &[Ch::Put(F, text(k).as_bytes())], msg);
    }
    r.git(&["update-ref", "refs/heads/svn/base", &base]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::create_dir_all(r.dir.path().join("Code")).unwrap();
    std::fs::write(r.dir.path().join(F), text(60)).unwrap();
    let started = std::time::Instant::now();
    let got = check_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    let took = started.elapsed();
    assert_eq!((got.leaks.len(), got.cleared.len()), (30, 0));
    assert!(took.as_secs() < 5, "提交框会卡住：{took:?}");
}

#[test]
fn revert_after_merging_the_new_baseline_is_still_reported() {
    // 补丁把同事的改动收了进去；之后新基线（含同事的改动）合并进分支，Revert 写回最早的内容。
    // 分叉点变成了新基线、与 SVN BASE 相同，但补丁是从更早的内容改出来的
    let s = y4(&[], false);
    let theirs = y4(&[(20, "colleague")], false);
    let a = y4(&[(5, LOG_OFF), (20, "colleague")], false);
    let r = Repo::new();
    let base = commit_on(&r, None, &[Ch::Put(F, s.as_bytes())], "S");
    let patch = commit_on(&r, Some(&base), &[Ch::Put(F, a.as_bytes())], LOCAL_ONLY_MSG);
    let new_base = commit_on(&r, Some(&base), &[Ch::Put(F, theirs.as_bytes())], "新基线");
    let tree = format!("{patch}^{{tree}}");
    let merge = r.git(&[
        "commit-tree",
        &tree,
        "-p",
        &patch,
        "-p",
        &new_base,
        "-m",
        "合并",
    ]);
    let head = commit_on(&r, Some(&merge), &[Ch::Put(F, s.as_bytes())], REVERT_MSG);
    r.git(&["update-ref", "refs/heads/svn/base", &new_base]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::create_dir_all(r.dir.path().join("Code")).unwrap();
    std::fs::write(r.dir.path().join(F), y4(&[(38, "feature")], false)).unwrap();
    fake_svn_base(&r, F, Some(theirs.as_bytes()));
    let got = check_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert!(got.cleared.is_empty(), "{:?}", got.cleared);
    assert_eq!(got.leaks[0].commit, head);
}

#[test]
fn revert_is_still_reported_when_no_working_copy_is_found() {
    // 钩子总在工作副本里跑，找不到 .svn 说明是没找对（例如经 junction 打开），不能当成「没问题」
    let s = y4(&[], false);
    let r = Repo::new();
    let base = commit_on(&r, None, &[Ch::Put(F, s.as_bytes())], "S");
    let l = y4(&[(5, LOG_OFF)], false);
    let patch = commit_on(&r, Some(&base), &[Ch::Put(F, l.as_bytes())], LOCAL_ONLY_MSG);
    let head = commit_on(&r, Some(&patch), &[Ch::Put(F, s.as_bytes())], REVERT_MSG);
    r.git(&["update-ref", "refs/heads/svn/base", &base]);
    r.git(&["update-ref", "refs/heads/main", &head]);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::create_dir_all(r.dir.path().join("Code")).unwrap();
    std::fs::write(r.dir.path().join(F), y4(&[(20, "feature")], false)).unwrap();
    let got = check_on_disk(&r.s(), &[abs(&r, F)]).unwrap();
    assert_eq!((got.leaks.len(), got.cleared.len()), (1, 0));
}
