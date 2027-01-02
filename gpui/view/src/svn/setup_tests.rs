#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use super::*;
use jkk_core::engine::svn_health::Health;
use jkk_core::engine::svn_init::RenamedGitignore;

fn rule(effect: RuleEffect, pattern: &str) -> GitignoreRule {
    GitignoreRule {
        line: 5,
        pattern: pattern.into(),
        effect,
        count: 2,
        samples: vec!["Code/a.exe".into(), "Code/b.exe".into()],
    }
}

fn conflict(effect: RuleEffect) -> GitignoreConflict {
    GitignoreConflict {
        path: "Code/.gitignore".into(),
        full_path: "C:\\w\\Code\\.gitignore".into(),
        versioned: false,
        active_after_rename: false,
        rules: vec![rule(effect, "*.exe")],
    }
}

#[test]
fn directories_are_one_per_line() {
    assert_eq!(
        parse_dirs(" Code/ \r\n\r\n  Art/Icons\n"),
        ["Code/", "Art/Icons"]
    );
    assert!(parse_dirs(" \n ").is_empty());
}

#[test]
fn a_directory_gets_its_slash() {
    let raw = ["Code", "Code/", "Art\\Icons", "Code/A.cs"];
    let raw = raw.map(str::to_string).to_vec();
    let got = mark_dirs(raw, |p| !p.contains('.'));
    assert_eq!(got, ["Code/", "Art/Icons/", "Code/A.cs"]);
}

#[test]
fn extensions_are_read_the_way_they_were_meant() {
    let cases: &[(&str, &[&str])] = &[
        ("cs, .ts ,cs", &[".cs", ".ts"]),
        ("*", &["*"]),
        ("", &[]),
        ("  ,  ", &[]),
        (".cs、.lua、.java", &[".cs", ".lua", ".java"]),
        (".cs，.lua；.java;.m", &[".cs", ".lua", ".java", ".m"]),
        (".cs .lua\t.java\n.m", &[".cs", ".lua", ".java", ".m"]),
        // 输入法句点、半角片假名的顿号句号、零宽字符
        (
            "\u{3002}cs\u{3001}\u{FF0E}lua\u{FF64}\u{FF61}java",
            &[".cs", ".lua", ".java"],
        ),
        (".cs\u{200B},\u{FEFF}.lua", &[".cs", ".lua"]),
        // 句末的点、连着的点
        ("cs，lua\u{3002}", &[".cs", ".lua"]),
        (". cs", &[".cs"]),
        ("..", &[]),
        ("...cs", &[".cs"]),
        (".\u{3002}lua", &[".lua"]),
        (".cs\u{3002}.lua", &[".cs", ".lua"]),
        // 全角字母、数字、星号
        ("\u{FF0E}\u{FF43}\u{FF53}", &[".cs"]),
        ("\u{FF0A}.lua", &[".lua"]),
        (".mp\u{FF14}", &[".mp4"]),
        ("*.cs, *.lua", &[".cs", ".lua"]),
        (".cs.meta", &[".cs.meta"]),
    ];
    for (raw, want) in cases {
        assert_eq!(parse_extensions(raw), *want, "{raw:?}");
    }
}

#[test]
fn conflicts_name_the_file_the_line_and_what_it_does() {
    assert!(conflicts_note(&[]).is_none());
    let n = conflicts_note(&[conflict(RuleEffect::Excludes)]).unwrap();
    assert!(n.detail.contains("C:\\w\\Code\\.gitignore"));
    assert!(n
        .detail
        .contains("第 5 行 `*.exe`：挡掉 2 个 SVN 里有的文件，例如 Code/a.exe、Code/b.exe"));
    let team = GitignoreConflict {
        versioned: true,
        active_after_rename: true,
        ..conflict(RuleEffect::Includes)
    };
    let n = conflicts_note(&[team]).unwrap();
    assert!(n.detail.contains("（受 SVN 版本控制）") && n.detail.contains("外层的"));
    assert!(n.detail.contains("多收 2 个你没选的文件"));
}

#[test]
fn what_blocks_depends_on_the_tick() {
    let team = GitignoreConflict {
        versioned: true,
        ..conflict(RuleEffect::Excludes)
    };
    assert!(blocked(&[], false).is_none() && blocked(&[], true).is_none());
    // 团队的规则：不改它，只能照它来
    assert!(blocked(std::slice::from_ref(&team), false)
        .unwrap()
        .contains("受 SVN 版本控制"));
    assert!(blocked(&[team], true).is_none());
    // 多收：停用就没事，尊重就不行
    let more = conflict(RuleEffect::Includes);
    assert!(blocked(std::slice::from_ref(&more), false).is_none());
    assert!(blocked(std::slice::from_ref(&more), true)
        .unwrap()
        .contains("不允许多收"));
    // 藏在外层后面的，尊重时不起作用
    let hidden = GitignoreConflict {
        active_after_rename: true,
        ..more
    };
    assert!(blocked(&[hidden], true).is_none());
}

fn report() -> InitReport {
    InitReport {
        node_rev: 3,
        baseline: "a".into(),
        health: Health::Verified {
            rev: 3,
            unverified: Vec::new(),
        },
        pinned: Vec::new(),
        timings: Vec::new(),
        gitignore: GitignoreOutcome {
            respected: false,
            conflicts: Vec::new(),
            disabled: Vec::new(),
        },
    }
}

#[test]
fn the_last_page_says_only_what_happened() {
    assert_eq!(done_notes(&report()).len(), 1);
    let mut r = report();
    r.gitignore.conflicts = vec![conflict(RuleEffect::Excludes)];
    r.gitignore.disabled = vec![RenamedGitignore {
        from: "old".into(),
        to: "C:\\w\\new".into(),
    }];
    r.pinned = vec![PinnedExternal {
        defined_in: "Code".into(),
        local_path: "Code/pin".into(),
        pinned_rev: 1,
    }];
    r.timings = vec![
        PhaseTiming {
            phase: "one".into(),
            millis: 1200,
        },
        PhaseTiming {
            phase: "two".into(),
            millis: 95_000,
        },
        PhaseTiming {
            phase: "three".into(),
            millis: 900,
        },
    ];
    let notes = done_notes(&r);
    assert!(notes[1].detail.contains("old → new") && notes[1].detail.contains("改回原名"));
    assert!(notes[2].detail.contains("Code/pin → r1") && notes[2].detail.contains("单独更新"));
    assert!(
        notes[3].title.contains("1 分 37 秒") && notes[3].detail == "one  1.2 秒\ntwo  1 分 35 秒"
    );
    // 尊重时列出没收的
    r.gitignore.respected = true;
    r.gitignore.disabled.clear();
    assert!(done_notes(&r)[1].detail.contains("2 个，例如 Code/a.exe"));
}

#[test]
fn durations_round_like_the_engine_does() {
    let cases = [
        (0, "0.0 秒"),
        (1249, "1.2 秒"),
        (1250, "1.3 秒"),
        (59_949, "59.9 秒"),
        (59_950, "1 分 0 秒"),
        (89_500, "1 分 30 秒"),
    ];
    for (ms, want) in cases {
        assert_eq!(duration(ms), want);
    }
}

#[test]
fn a_failure_keeps_its_lines_and_adds_what_to_do() {
    let e = GitError::new("x", "first\n\n  a\n  b\n");
    let n = failed(&e);
    assert_eq!((n.title.as_str(), n.detail.as_str()), ("first", "  a\n  b"));
    let n = failed(&GitError::new("svn_baseline_lying", "**stop**\nCode/A.cs"));
    assert_eq!(n.title, "stop");
    assert!(n.detail.starts_with("Code/A.cs\n\n") && n.detail.contains("不是你的本地修改"));
    assert!(needs_another_look(&GitError::new(
        "svn_gitignore_unconfirmed",
        "x"
    )));
    assert!(!needs_another_look(&GitError::new(
        "svn_gitignore_versioned",
        "x"
    )));
}
