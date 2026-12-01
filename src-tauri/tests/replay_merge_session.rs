#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 重放的合并走一个 `merge-tree --stdin` 会话之后，结果与逐个单次调用完全相同
//! （计划 `2026-11-30-replay-merge-tree-stdin.md` Task 3）。
//!
//! 每个场景重放两遍：一遍走会话，一遍在 `fault::force_single()` 下走改动前的单次调用，两个
//! `ReplayOutcome` 必须 `==`（map、dropped、rewritten、resolved；冲突时 at、files、tree、stages）。
//! 作者与提交者都钉住，两遍建出的提交 OID 才会相同。
//!
//! 提交者用进程的环境变量钉住，值固定，只设一次（`Once`）。

use app_lib::engine::git_cli::{run_git, run_git_env, run_git_stdin, GitVersion};
use app_lib::engine::svn_replay::{
    commits_between, fault, no_resolved, no_superseded, replay_onto, ReplayCodes, ReplayCommit,
    ReplayOpts, ReplayOutcome, Resolution,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Once;
use tempfile::TempDir;

const CODES: ReplayCodes = ReplayCodes {
    conflict: "t_conflict",
    too_old: "t_too_old",
    too_old_message: "git 太旧",
    failed: "t_failed",
};

const AUTHOR: [(&str, &str); 3] = [
    ("GIT_AUTHOR_NAME", "作者"),
    ("GIT_AUTHOR_EMAIL", "a@x"),
    ("GIT_AUTHOR_DATE", "1700000000 +0800"),
];

fn pin_committer() {
    static PIN: Once = Once::new();
    PIN.call_once(|| {
        std::env::set_var("GIT_COMMITTER_NAME", "Replayer");
        std::env::set_var("GIT_COMMITTER_EMAIL", "replayer@x");
        std::env::set_var("GIT_COMMITTER_DATE", "1750000000 +0800");
    });
}

/// 一次文件改动：`Some` 写入内容，`None` 删除。
type Edit<'a> = (&'a str, Option<&'a [u8]>);

struct Fx {
    _dir: TempDir,
    repo: String,
}

impl Fx {
    fn new() -> Self {
        pin_committer();
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_str().unwrap().to_string();
        let fx = Self { _dir: dir, repo };
        fx.git(&["init", "-q"]);
        fx
    }

    fn git(&self, args: &[&str]) -> String {
        run_git(&self.repo, args)
            .unwrap_or_else(|e| panic!("git {args:?}: {}", e.message))
            .trim()
            .to_string()
    }

    fn blob(&self, body: &[u8]) -> String {
        run_git_stdin(&self.repo, &["hash-object", "-w", "--stdin"], body)
            .unwrap()
            .trim()
            .to_string()
    }

    /// 在 `parent` 的树上做 `edits` 建一个提交。`edits` 为空就是原本就空的提交。
    fn commit(&self, parent: Option<&str>, edits: &[Edit], msg: &str) -> String {
        match parent {
            Some(p) => self.git(&["read-tree", p]),
            None => self.git(&["read-tree", "--empty"]),
        };
        // 一次 `--index-info` 写完全部条目；同样的内容只 hash 一次（300 个文件的场景只有三种内容）
        let mut blobs: BTreeMap<&[u8], String> = BTreeMap::new();
        let zero = "0".repeat(40);
        let mut info = Vec::new();
        for (path, body) in edits {
            let line = match body {
                Some(b) => {
                    let oid = match blobs.get(b) {
                        Some(o) => o.clone(),
                        None => {
                            let o = self.blob(b);
                            blobs.insert(b, o.clone());
                            o
                        }
                    };
                    format!("100644 {oid}\t{path}")
                }
                None => format!("0 {zero}\t{path}"),
            };
            info.extend_from_slice(line.as_bytes());
            info.push(0);
        }
        if !info.is_empty() {
            run_git_stdin(&self.repo, &["update-index", "-z", "--index-info"], &info).unwrap();
        }
        let tree = self.git(&["write-tree"]);
        let mut args = vec!["commit-tree", tree.as_str(), "-m", msg];
        if let Some(p) = parent {
            args.extend(["-p", p]);
        }
        run_git_env(&self.repo, &args, &AUTHOR)
            .unwrap()
            .trim()
            .to_string()
    }

    /// 从 `from` 起一个接一个建提交，返回最后一个。
    fn chain(&self, from: &str, steps: &[Vec<Edit>]) -> String {
        let mut cur = from.to_string();
        for (i, edits) in steps.iter().enumerate() {
            cur = self.commit(Some(&cur), edits, &format!("第 {i} 个提交"));
        }
        cur
    }

    fn commits(&self, base: &str, head: &str) -> Vec<ReplayCommit> {
        commits_between(&self.repo, base, head, &CODES).unwrap()
    }
}

/// 三行的文件，第二行可换：两边各改第二行就是内容冲突。
fn three(mid: &str) -> Vec<u8> {
    format!("first\n{mid}\nlast\n").into_bytes()
}

fn run(fx: &Fx, onto: &str, commits: &[ReplayCommit], opts: &ReplayOpts) -> ReplayOutcome {
    replay_onto(&fx.repo, onto, commits, opts, &mut BTreeMap::new())
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}

fn opts<'a>(
    drop_empty: bool,
    superseded: &'a dyn Fn(&ReplayCommit) -> BTreeSet<String>,
    resolved: &'a dyn Fn(&ReplayCommit) -> BTreeMap<String, Resolution>,
) -> ReplayOpts<'a> {
    ReplayOpts {
        drop_empty,
        superseded,
        resolved,
        codes: CODES,
    }
}

/// 走会话与走单次调用各重放一遍，断言结果相同，返回结果。
fn both(fx: &Fx, onto: &str, commits: &[ReplayCommit], o: &ReplayOpts) -> ReplayOutcome {
    let before = fault::session_lines();
    let via_session = run(fx, onto, commits, o);
    // 会话若一直静默退回单次调用，下面的比较永远相等、什么也没证明（独立 review 第 2 条）
    assert!(fault::session_lines() > before, "这一遍没有一行是会话答的");
    let single = {
        let _g = fault::force_single();
        run(fx, onto, commits, o)
    };
    assert_eq!(via_session, single, "会话与单次调用的结果不同");
    via_session
}

fn plain() -> ReplayOpts<'static> {
    opts(true, &no_superseded, &no_resolved)
}

fn done_len(out: &ReplayOutcome) -> usize {
    match out {
        ReplayOutcome::Done { map, .. } => map.len(),
        other => panic!("应当 Done：{other:?}"),
    }
}

fn conflict_at(out: &ReplayOutcome) -> (&str, &[String]) {
    match out {
        ReplayOutcome::Conflict { at, files, .. } => (at.as_str(), files.as_slice()),
        other => panic!("应当冲突：{other:?}"),
    }
}

/// base 有 a.txt；onto 改 a.txt 的第二行；分支上 `n` 个提交各加一个文件，第 `conflict_at` 个（从 0 数）
/// 也改 a.txt 的第二行。
fn chain_fixture(n: usize, conflict_at: Option<usize>) -> (Fx, String, Vec<ReplayCommit>) {
    let fx = Fx::new();
    let a0 = three("base");
    let base = fx.commit(None, &[("a.txt", Some(&a0))], "base");
    let svn = three("SVN");
    let onto = fx.commit(Some(&base), &[("a.txt", Some(&svn))], "svn");
    let mine = three("MINE");
    let names: Vec<String> = (0..n).map(|i| format!("Code/m{i}.txt")).collect();
    let steps: Vec<Vec<Edit>> = (0..n)
        .map(|i| {
            let mut e: Vec<Edit> = vec![(names[i].as_str(), Some(names[i].as_bytes()))];
            if Some(i) == conflict_at {
                e.push(("a.txt", Some(&mine)));
            }
            e
        })
        .collect();
    let head = fx.chain(&base, &steps);
    let commits = fx.commits(&base, &head);
    (fx, onto, commits)
}

#[test]
fn clean_chain_25() {
    let (fx, onto, commits) = chain_fixture(25, None);
    assert_eq!(done_len(&both(&fx, &onto, &commits, &plain())), 25);
}

#[test]
fn content_conflict_midway() {
    let (fx, onto, commits) = chain_fixture(15, Some(9));
    let out = both(&fx, &onto, &commits, &plain());
    let (at, files) = conflict_at(&out);
    assert_eq!(at, commits[9].oid);
    assert_eq!(files, ["a.txt"]);
}

#[test]
fn modify_delete_conflict() {
    let fx = Fx::new();
    let base = fx.commit(None, &[("d.txt", Some(b"d\n"))], "base");
    let onto = fx.commit(Some(&base), &[("d.txt", None)], "svn 删掉");
    let head = fx.chain(&base, &[vec![("d.txt", Some(b"mine\n"))]]);
    let out = both(&fx, &onto, &fx.commits(&base, &head), &plain());
    assert_eq!(conflict_at(&out).1, ["d.txt"]);
}

#[test]
fn rename() {
    let fx = Fx::new();
    let body: String = (0..30).map(|i| format!("line {i}\n")).collect();
    let svn_body = body.replace("line 3\n", "line 3 svn\n");
    let base = fx.commit(None, &[("r.txt", Some(body.as_bytes()))], "base");
    let onto = fx.commit(Some(&base), &[("r.txt", Some(svn_body.as_bytes()))], "svn");
    let head = fx.chain(
        &base,
        &[vec![
            ("r.txt", None),
            ("moved/r2.txt", Some(body.as_bytes())),
        ]],
    );
    let out = both(&fx, &onto, &fx.commits(&base, &head), &plain());
    assert_eq!(done_len(&out), 1, "改名后 SVN 的改动跟着走，不冲突");
}

#[test]
fn chinese_paths() {
    let fx = Fx::new();
    let a0 = three("base");
    let base = fx.commit(None, &[("目录/文件 一.txt", Some(&a0))], "base");
    let svn = three("SVN");
    let onto = fx.commit(Some(&base), &[("目录/文件 一.txt", Some(&svn))], "svn");
    let mine = three("我的");
    let head = fx.chain(
        &base,
        &[
            vec![("新目录/新文件.txt", Some("新\n".as_bytes()))],
            vec![("目录/文件 一.txt", Some(&mine))],
        ],
    );
    let out = both(&fx, &onto, &fx.commits(&base, &head), &plain());
    assert_eq!(conflict_at(&out).1, ["目录/文件 一.txt"]);
}

#[test]
fn binary_file() {
    let fx = Fx::new();
    let base = fx.commit(None, &[("bin.dat", Some(b"\x00\x01base\xff"))], "base");
    let onto = fx.commit(Some(&base), &[("bin.dat", Some(b"\x00\x01svn\xff"))], "svn");
    let head = fx.chain(
        &base,
        &[
            vec![("other.dat", Some(b"\x00new\xfe"))],
            vec![("bin.dat", Some(b"\x00\x01mine\xff"))],
        ],
    );
    let out = both(&fx, &onto, &fx.commits(&base, &head), &plain());
    assert_eq!(conflict_at(&out).1, ["bin.dat"]);
}

#[test]
fn became_empty_dropped_and_originally_empty_kept() {
    let fx = Fx::new();
    let a0 = three("base");
    let base = fx.commit(None, &[("a.txt", Some(&a0))], "base");
    let svn = three("SVN");
    let onto = fx.commit(Some(&base), &[("a.txt", Some(&svn))], "svn");
    // 第一个提交做了与 SVN 相同的改动（重放后变空，丢弃）；第二个原本就空（保留）
    let head = fx.chain(&base, &[vec![("a.txt", Some(&svn))], vec![]]);
    let commits = fx.commits(&base, &head);
    match both(&fx, &onto, &commits, &plain()) {
        ReplayOutcome::Done { dropped, map, .. } => {
            assert_eq!(dropped, [commits[0].oid.clone()]);
            assert_eq!(map.len(), 2);
        }
        other => panic!("应当 Done：{other:?}"),
    }
}

#[test]
fn superseded_c_prime() {
    let (fx, onto, commits) = chain_fixture(5, Some(2));
    let third = commits[2].oid.clone();
    let p = move |c: &ReplayCommit| {
        if c.oid == third {
            BTreeSet::from(["a.txt".to_string()])
        } else {
            BTreeSet::new()
        }
    };
    match both(&fx, &onto, &commits, &opts(true, &p, &no_resolved)) {
        ReplayOutcome::Done { rewritten, .. } => {
            assert_eq!(
                rewritten,
                [(commits[2].oid.clone(), vec!["a.txt".to_string()])]
            );
        }
        other => panic!("换成 SVN 版本之后应当不冲突：{other:?}"),
    }
}

#[test]
fn resolved_continue_after_conflict() {
    let (fx, onto, commits) = chain_fixture(8, Some(3));
    let blob = fx.blob(b"first\nRESOLVED\nlast\n");
    let fourth = commits[3].oid.clone();
    let r = move |c: &ReplayCommit| {
        if c.oid == fourth {
            BTreeMap::from([(
                "a.txt".to_string(),
                Resolution {
                    mode: "100644".to_string(),
                    blob: blob.clone(),
                },
            )])
        } else {
            BTreeMap::new()
        }
    };
    match both(&fx, &onto, &commits, &opts(true, &no_superseded, &r)) {
        ReplayOutcome::Done { resolved, map, .. } => {
            assert_eq!(
                resolved,
                [(commits[3].oid.clone(), vec!["a.txt".to_string()])]
            );
            assert_eq!(map.len(), 8, "冲突之后的提交照常重放");
        }
        other => panic!("应当 Done：{other:?}"),
    }
}

#[test]
fn shared_memo_two_branches() {
    let fx = Fx::new();
    let base = fx.commit(None, &[("a.txt", Some(b"a\n"))], "base");
    let onto = fx.commit(Some(&base), &[("svn.txt", Some(b"s\n"))], "svn");
    let shared = fx.chain(
        &base,
        &[
            vec![("s1.txt", Some(b"1\n"))],
            vec![("s2.txt", Some(b"2\n"))],
        ],
    );
    let x = fx.chain(&shared, &[vec![("x.txt", Some(b"x\n"))]]);
    let y = fx.chain(&shared, &[vec![("y.txt", Some(b"y\n"))]]);
    let (xs, ys) = (fx.commits(&base, &x), fx.commits(&base, &y));
    let o = plain();
    let pair = || {
        let mut memo = BTreeMap::new();
        let a = replay_onto(&fx.repo, &onto, &xs, &o, &mut memo).unwrap();
        let b = replay_onto(&fx.repo, &onto, &ys, &o, &mut memo).unwrap();
        (a, b, memo)
    };
    let via_session = pair();
    let single = {
        let _g = fault::force_single();
        pair()
    };
    assert_eq!(via_session, single);
}

#[test]
fn conflict_style_zdiff3() {
    let (fx, onto, commits) = chain_fixture(4, Some(1));
    fx.git(&["config", "merge.conflictStyle", "zdiff3"]);
    let out = both(&fx, &onto, &commits, &plain());
    assert_eq!(conflict_at(&out).1, ["a.txt"]);
}

#[test]
fn many_conflicts_large_record() {
    // 300 个文件同时冲突：一条记录的说明文字远超管道缓冲（64 KB），不能卡住
    let fx = Fx::new();
    let names: Vec<String> = (0..300)
        .map(|i| format!("Assets/Scripts/Some/Fairly/Long/Directory/Name/File_{i:04}.cs"))
        .collect();
    let (b, s, m) = (three("base"), three("SVN"), three("MINE"));
    let with = |body: &[u8]| -> Vec<(String, Vec<u8>)> {
        names.iter().map(|n| (n.clone(), body.to_vec())).collect()
    };
    fn edits(v: &[(String, Vec<u8>)]) -> Vec<Edit<'_>> {
        v.iter()
            .map(|(n, body)| (n.as_str(), Some(body.as_slice())))
            .collect()
    }
    let (vb, vs, vm) = (with(&b), with(&s), with(&m));
    let base = fx.commit(None, &edits(&vb), "base");
    let onto = fx.commit(Some(&base), &edits(&vs), "svn");
    let head = fx.chain(&base, &[vec![("x.txt", Some(b"x\n"))], edits(&vm)]);
    let out = both(&fx, &onto, &fx.commits(&base, &head), &plain());
    assert_eq!(conflict_at(&out).1.len(), 300);
}

#[test]
fn old_git_never_starts_a_session() {
    // 2.49 之前 --stdin 不 flush：起了会话就会在第一次读上永远卡住（独立 review 高危 1）
    let (fx, onto, commits) = chain_fixture(6, Some(4));
    let single = {
        let _g = fault::force_single();
        run(&fx, &onto, &commits, &plain())
    };
    for v in [GitVersion(2, 43, 0), GitVersion(2, 48, 1)] {
        let before = fault::session_lines();
        let out = {
            let _g = fault::pretend_git_version(v);
            run(&fx, &onto, &commits, &plain())
        };
        assert_eq!(fault::session_lines(), before, "{v} 上不该起会话");
        assert_eq!(out, single, "{v}");
    }
}

#[test]
fn break_session_after() {
    for n in [0, 1, 5] {
        for conflict in [None, Some(9)] {
            let (fx, onto, commits) = chain_fixture(12, conflict);
            let single = {
                let _g = fault::force_single();
                run(&fx, &onto, &commits, &plain())
            };
            let broken = {
                let _g = fault::break_session_after(n);
                run(&fx, &onto, &commits, &plain())
            };
            assert_eq!(broken, single, "会话在第 {n} 行后断掉（冲突 {conflict:?}）");
        }
    }
}
