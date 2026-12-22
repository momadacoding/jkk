#![allow(clippy::unwrap_used, clippy::panic, clippy::print_stderr)] // 测试里 unwrap / panic 即断言；耗时打到 stderr
//! 按组提交 L1 + L2 的耗时（计划 `2026-12-20-svn-group-commit-pr2.md` Task 7 Step 1）。
//!
//! 默认不跑（`#[ignore]`）：要造约 6000 个 `.lua` 的树。手动跑：
//! `cargo test --release --test svn_group_checks_perf -- --ignored --nocapture`
//!
//! 只要 git，不要 SVN：直接调 L1 / L2 的入口。基线 6000 个文件；S（20 个文件）每个加一个函数、调一个 U 的名字；
//! U（30 个文件）每个加一个函数。S 在前、U 在后，所以 T 就是 S 那个提交的树。

use app_lib::engine::svn_group_names::{check_names, NamesInput};
use app_lib::engine::svn_group_syntax::{check_syntax, SyntaxInput};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Instant;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn module(i: usize, extra: &str) -> String {
    let body: String = (0..40)
        .map(|k| format!("function M{i}.f{k}(a, b)\n  local x = a + b * {k}\n  if x > {k} then\n    return Helper.go(x)\n  end\n  return x\nend\n\n"))
        .collect();
    format!("local M{i} = {{}}\n\n{body}{extra}return M{i}\n")
}

#[test]
#[ignore = "造 6000 个文件，手动跑"]
fn l1_and_l2_on_a_big_tree() {
    let d = TempDir::new().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    git(r, &["config", "user.email", "t@t"]);
    git(r, &["config", "user.name", "t"]);
    const N: usize = 6000;
    let path = |i: usize| format!("Code/m{:02}/mod{i:05}.lua", i % 60);
    for i in 0..N {
        let p = r.join(path(i));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, module(i, "")).unwrap();
    }
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "base"]);
    let baseline = git(r, &["rev-parse", "HEAD"]);
    let s_files: Vec<String> = (0..20).map(|i| path(i * 7)).collect();
    for (k, f) in s_files.iter().enumerate() {
        let i = k * 7;
        std::fs::write(
            r.join(f),
            module(
                i,
                &format!("function M{i}.added()\n  return Util.FromB{k}()\nend\n\n"),
            ),
        )
        .unwrap();
    }
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "[featureA] s"]);
    let s = git(r, &["rev-parse", "HEAD"]);
    let tree = git(r, &["rev-parse", "HEAD^{tree}"]);
    for k in 0..30 {
        let i = 3000 + k;
        std::fs::write(
            r.join(path(i)),
            module(
                i,
                &format!("function Util.FromB{k}()\n  return {k}\nend\n\n"),
            ),
        )
        .unwrap();
    }
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "[featureB] u"]);
    let head = git(r, &["rev-parse", "HEAD"]);
    let repo = r.to_str().unwrap();

    let blob = |rev: &str, p: &str| git(r, &["rev-parse", &format!("{rev}:{p}")]);
    let inputs: Vec<SyntaxInput> = s_files
        .iter()
        .map(|p| SyntaxInput {
            path: p.clone(),
            target: blob(&s, p),
            head: Some(blob(&head, p)),
            base: Some(blob(&baseline, p)),
        })
        .collect();

    let t0 = Instant::now();
    let syntax = check_syntax(repo, &inputs, None).unwrap();
    let l1 = t0.elapsed();
    assert!(syntax.issues.is_empty());
    assert_eq!(syntax.checked, 20);

    let all = |ps: &[String]| Ok(ps.iter().cloned().collect::<BTreeSet<String>>());
    let selected = vec![s.clone()];
    let input = NamesInput {
        baseline: &baseline,
        head: &head,
        target_tree: &tree,
        files: &s_files,
        selected: &selected,
        inside: &all,
    };
    let t1 = Instant::now();
    let names = check_names(repo, &input).unwrap();
    let l2 = t1.elapsed();
    assert_eq!(names.warnings.len(), 20, "{names:?}");

    // 单独量一次 grep（20 个名字，整棵 T）
    let mut args = vec!["grep", "-z", "-o", "-w", "-F"];
    let ns: Vec<String> = (0..20).map(|k| format!("FromB{k}")).collect();
    for n in &ns {
        args.push("-e");
        args.push(n);
    }
    args.extend([tree.as_str(), "--", ":(icase)*.lua", ":(icase)*.cs"]);
    let t2 = Instant::now();
    let _ = Command::new("git")
        .current_dir(r)
        .args(&args)
        .output()
        .unwrap();
    let grep = t2.elapsed();
    eprintln!(
        "N={N} F=20 U=30: L1 {:?}，L2 {:?}（其中一条 git grep 约 {:?}），合计 {:?}",
        l1,
        l2,
        grep,
        l1 + l2
    );
}
