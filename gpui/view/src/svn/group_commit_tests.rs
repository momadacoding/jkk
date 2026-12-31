#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use jkk_core::engine::svn_group_commit::GroupFile;
use jkk_core::engine::svn_group_names::CommitRef;

use super::*;

fn c(oid: &str, summary: &str) -> GroupCandidate {
    GroupCandidate {
        oid: format!("{oid:0<40}"),
        summary: summary.into(),
        local_only: false,
        merge: false,
    }
}

fn names(groups: &[CommitGroup]) -> Vec<&str> {
    groups.iter().map(|g| g.name.as_str()).collect()
}

#[test]
fn a_group_is_the_bracketed_start_of_the_first_line() {
    for (summary, group) in [
        ("[featureA] 加入口按钮", "featureA"),
        ("  [ featureA ]加入口按钮", "featureA"),
        ("[featureA]", "featureA"),
        // 组名到第一个 `]` 为止
        ("[a]b] x", "a"),
        ("[]x", UNGROUPED),
        ("[  ] x", UNGROUPED),
        ("[没写完", UNGROUPED),
        ("加入口按钮", UNGROUPED),
        ("加入口 [featureA] 按钮", UNGROUPED),
        ("", UNGROUPED),
    ] {
        assert_eq!(parse_group(summary), group, "{summary}");
    }
    assert_eq!(strip_group("[featureA]  加入口按钮"), "加入口按钮");
    assert_eq!(strip_group("[featureA]"), "");
    // 空组名不算前缀
    assert_eq!(strip_group("[] x"), "[] x");
    assert_eq!(group_label(UNGROUPED), "未分组");
}

#[test]
fn the_latest_group_comes_first_and_the_ungrouped_last() {
    assert!(build_groups(&[]).is_empty());
    let groups = build_groups(&[
        c("1", "[featureA] a1"),
        c("2", "没有前缀"),
        c("3", "[featureB] b1"),
        // 多余的空白不会拆成两组
        c("4", "[ featureA ] a2"),
        c("5", "又一个没有前缀"),
    ]);
    assert_eq!(names(&groups), ["featureA", "featureB", UNGROUPED]);
    let commits: Vec<&str> = groups[0].commits.iter().map(|c| &*c.summary).collect();
    assert_eq!(commits, ["[featureA] a1", "[ featureA ] a2"]);
}

#[test]
fn local_only_and_merge_commits_are_shown_but_cannot_be_picked() {
    let local = |oid, summary| GroupCandidate {
        local_only: true,
        ..c(oid, summary)
    };
    let groups = build_groups(&[
        c("1", "[featureA] a1"),
        local("2", "[featureA] 本地配置"),
        GroupCandidate {
            merge: true,
            ..c("3", "[featureA] Merge")
        },
        // 点进去什么都提交不了的组不列
        local("4", "[featureB] 本地"),
    ]);
    assert_eq!(names(&groups), ["featureA"]);
    assert_eq!(groups[0].commits.len(), 1);
    let why: Vec<&str> = groups[0].left_out.iter().map(why_left_out).collect();
    assert_eq!(why, ["仅本地，不参与", "merge 提交，不能单独提交"]);
}

#[test]
fn unticked_commits_stay_unticked_after_being_replayed() {
    let before = [c("1", "[a] x"), c("2", "[a] y"), c("3", "[a] z")];
    let out = |of: &GroupCandidate| HashSet::from([of.oid.clone()]);
    // 编号没变：同名的别的提交不受影响
    let same = [c("2", "[a] y"), c("9", "[a] y")];
    assert_eq!(
        carry_excluded(&before, &out(&before[1]), &same),
        out(&same[0])
    );
    let replayed = [c("7", "[a] x"), c("8", "[a] y"), c("9", "[a] z")];
    let kept = carry_excluded(&before, &out(&before[1]), &replayed);
    assert_eq!(kept, out(&replayed[1]));
    // 分不清是哪一个时都去掉
    let twice = [c("7", "[a] y"), c("8", "[a] y")];
    assert_eq!(carry_excluded(&before, &out(&before[1]), &twice).len(), 2);
    assert!(carry_excluded(&before, &HashSet::new(), &replayed).is_empty());
}

#[test]
fn the_default_message_lists_what_is_picked() {
    let (a, b) = (c("1", "[featureA] 加入口按钮"), c("2", "[featureA] 文案"));
    assert_eq!(default_message("featureA", &[&a]), "[featureA] 加入口按钮");
    assert_eq!(
        default_message("featureA", &[&a, &b]),
        "[featureA]\n- 加入口按钮\n- 文案"
    );
    // 没有摘要时写提交号，不留一行空的
    let (bare, blank) = (c("1a2b3c4", "[featureA]"), c("1a2b3c4", "  "));
    assert_eq!(
        default_message("featureA", &[&bare, &b]),
        "[featureA]\n- 1a2b3c4\n- 文案"
    );
    assert_eq!(default_message("featureA", &[&blank]), "1a2b3c4");
    let (x, y) = (c("1", "a"), c("2", "b"));
    assert_eq!(default_message(UNGROUPED, &[&x, &y]), "- a\n- b");
    assert_eq!(default_message("featureA", &[]), "");
}

#[test]
fn every_blocker_says_what_to_do_and_only_one_offers_to_follow() {
    let files = || vec!["Code/A.lua".to_string()];
    let all = [
        Blocker::TextConflict {
            commit: c("1a2b3c4", "").oid,
            files: files(),
        },
        Blocker::NoChanges,
        Blocker::Unsupported { files: files() },
        Blocker::OutsideWhitelist { files: files() },
        Blocker::Dirty { files: files() },
        Blocker::BaselineBehind { files: files() },
        Blocker::Stale { files: files() },
        Blocker::EolRuleMissing,
    ];
    for b in &all {
        let r = describe_blocker(b);
        assert!(r.text.chars().count() > 10, "{b:?}");
        let bare = matches!(b, Blocker::NoChanges | Blocker::EolRuleMissing);
        assert_eq!(r.lines.is_empty(), bare, "{b:?}");
        let behind = matches!(b, Blocker::BaselineBehind { .. });
        assert_eq!(r.follow, behind, "{b:?}");
    }
    assert!(describe_blocker(&all[0]).text.contains("1a2b3c4"));
}

fn dep(name: &str, used_in: &str) -> NameDependency {
    NameDependency {
        name: name.into(),
        qualified: format!("Util.{name}"),
        used_in: used_in.into(),
        used_line: 12,
        defined_in: "Code/Util.lua".into(),
        defined_by: Some(CommitRef {
            oid: c("5d6e7f8", "").oid,
            summary: "[featureB] 工具函数".into(),
        }),
        elsewhere: 0,
    }
}

fn file(path: &str) -> GroupFile {
    GroupFile {
        path: path.into(),
        status: "M".into(),
        head_blob: "x".into(),
        target_blob: "y".into(),
    }
}

fn preview() -> GroupCommitPreview {
    GroupCommitPreview {
        baseline_oid: "b".into(),
        head: "h".into(),
        branch: "master".into(),
        target_tree: Some("t".into()),
        files: vec![file("Code/main.lua"), file("Code/A.lua")],
        blockers: Vec::new(),
        warnings: Vec::new(),
        hints: Vec::new(),
        unchecked: Vec::new(),
        syntax_tool: "treeSitter".into(),
        syntax_checked: 2,
        luajit: None,
    }
}

fn warned() -> GroupCommitPreview {
    GroupCommitPreview {
        warnings: vec![dep("NewFromB", "Code/main.lua"), dep("Other", "Code/A.lua")],
        ..preview()
    }
}

fn stopped_by(b: Blocker, p: GroupCommitPreview) -> GroupCommitPreview {
    GroupCommitPreview {
        blockers: vec![b],
        ..p
    }
}

#[test]
fn the_button_says_what_is_still_missing() {
    let p = preview();
    assert_eq!(blocked(Some(&p), 1, "x", false), None);
    let why =
        |p: Option<&GroupCommitPreview>, n, message, ack| blocked(p, n, message, ack).unwrap();
    assert_eq!(why(None, 0, "x", false), "至少选一个提交");
    assert_eq!(why(None, 1, "x", false), "正在检查…");
    assert_eq!(why(Some(&p), 1, "  \n", false), "写一句提交说明");
    let no_tree = GroupCommitPreview {
        target_tree: None,
        ..preview()
    };
    let no_files = GroupCommitPreview {
        files: Vec::new(),
        ..preview()
    };
    assert_eq!(why(Some(&no_tree), 1, "x", false), "没有要提交的文件");
    assert_eq!(why(Some(&no_files), 1, "x", false), "没有要提交的文件");
    let w = warned();
    assert_eq!(why(Some(&w), 1, "x", false), "先确认「可能依赖别的组」");
    assert_eq!(blocked(Some(&w), 1, "x", true), None);
    // 确认过依赖也绕不过拦住的
    let both = stopped_by(Blocker::NoChanges, warned());
    assert_eq!(why(Some(&both), 1, "x", true), "先处理「检查」里的问题");
}

#[test]
fn what_is_sent_is_what_was_shown() {
    let sent = expect(
        vec!["c1".into(), "c2".into()],
        &preview(),
        "msg".into(),
        true,
    );
    assert_eq!(
        sent,
        GroupCommitExpect {
            commits: vec!["c1".into(), "c2".into()],
            head: "h".into(),
            baseline_oid: "b".into(),
            target_tree: "t".into(),
            files: vec!["Code/main.lua".into(), "Code/A.lua".into()],
            message: "msg".into(),
            acknowledged: Vec::new(),
        }
    );
    let acknowledged = |yes| expect(Vec::new(), &warned(), String::new(), yes).acknowledged;
    assert_eq!(
        acknowledged(true),
        ["NewFromB\0Code/main.lua", "Other\0Code/A.lua"]
    );
    assert!(acknowledged(false).is_empty());
}

#[test]
fn dependencies_and_syntax_problems_name_the_place() {
    let mut d = dep("NewFromB", "Code/main.lua");
    assert_eq!(
        describe_dependency(&d),
        "Code/main.lua 第 12 行用了 Util.NewFromB，它在 5d6e7f8「[featureB] 工具函数」里定义"
    );
    d.defined_by = None;
    d.elsewhere = 3;
    assert_eq!(
        describe_dependency(&d),
        "Code/main.lua 第 12 行用了 Util.NewFromB，它在 Code/Util.lua 里定义"
    );
    assert_eq!(
        describe_hint(&d),
        "Code/main.lua 第 12 行用了 Util.NewFromB（Code/Util.lua 里有定义），别处另有 3 处同名"
    );
    let issue = |source: &str| SyntaxIssue {
        path: "Code/main.lua".into(),
        line: 2,
        end_line: 2,
        message: "第 2 行的 function 没有对应的 end".into(),
        source: source.into(),
    };
    let r = describe_blocker(&Blocker::SyntaxError {
        issues: vec![issue("luajit"), issue("treeSitter")],
    });
    assert!(r.text.contains("语法：拆开后有文件解析不了"));
    assert_eq!(
        r.lines,
        [
            "Code/main.lua 第 2 行的 function 没有对应的 end（LuaJIT）",
            "Code/main.lua 第 2 行的 function 没有对应的 end（tree-sitter）"
        ]
    );
}

#[test]
fn passing_the_syntax_check_names_the_tool() {
    let ok = |tool: &str, files: Vec<GroupFile>| {
        syntax_ok(&GroupCommitPreview {
            syntax_tool: tool.into(),
            files,
            ..preview()
        })
    };
    let lua = || vec![file("Code/main.lua")];
    let text = |tool: &str| Some(format!("✓ 语法：2 个文件都能解析（{tool}）"));
    assert_eq!(ok("treeSitter", lua()), text("tree-sitter"));
    assert_eq!(ok("luajit", lua()), text("LuaJIT"));
    // LuaJIT 不查 C#
    let mixed = vec![file("Code/main.lua"), file("Code/A.CS")];
    assert_eq!(ok("luajit", mixed), text("LuaJIT / tree-sitter"));
    assert_eq!(ok("notNeeded", lua()), None);
    let broken = Blocker::SyntaxError { issues: Vec::new() };
    assert_eq!(syntax_ok(&stopped_by(broken, preview())), None);
}

fn left(retry: bool) -> NotRestored {
    NotRestored {
        path: if retry { "Code/main.lua" } else { "Code/A.lua" }.into(),
        head_blob: "h".into(),
        reason: "写不回去".into(),
        retry,
    }
}

fn committed(not_restored: Vec<NotRestored>) -> GroupCommitOutcome {
    GroupCommitOutcome::Committed {
        rev: 1251,
        files: vec!["Code/B.lua".into()],
        not_restored,
    }
}

fn plain(said: &Said) -> String {
    said.sheet.as_ref().unwrap().plain()
}

#[test]
fn a_clean_commit_needs_no_attention_and_is_followed() {
    let o = committed(Vec::new());
    assert!(should_follow(&o));
    let said = result(&o);
    assert_eq!(said.title, "已提交 r1251（1 个文件）");
    assert!(!said.attention);
    assert!(plain(&said).contains("Code/B.lua"));
}

#[test]
fn files_changed_meanwhile_are_listed_but_do_not_hold_up_following() {
    let o = committed(vec![left(false)]);
    assert!(should_follow(&o));
    let said = result(&o);
    assert!(said.attention);
    let text = plain(&said);
    assert!(text.contains("被改过，没有写回") && text.contains("Code/A.lua"));
    assert!(!text.contains("没能写回"));
    let lines = &said.sheet.as_ref().unwrap().lines;
    let compares = lines.iter().filter(|l| !l.picks.is_empty()).count();
    assert_eq!(compares, 1);
}

#[test]
fn files_that_could_not_be_written_back_wait_for_restore() {
    let o = committed(vec![left(false), left(true)]);
    assert!(!should_follow(&o));
    let said = result(&o);
    assert!(said.attention && said.summary.contains("「恢复」"));
    let message = || "E170013".to_string();
    for o in [
        GroupCommitOutcome::Rejected {
            message: message(),
            not_restored: vec![left(true)],
        },
        GroupCommitOutcome::Unknown {
            message: message(),
            not_restored: vec![left(true)],
        },
    ] {
        let text = plain(&result(&o));
        assert!(!text.contains("磁盘已恢复原样"), "{text}");
        assert!(text.contains("「恢复」") && text.contains("没能写回"));
    }
}

#[test]
fn a_refused_or_uncertain_commit_quotes_svn() {
    let rejected = GroupCommitOutcome::Rejected {
        message: "E165001: hook 拒绝".into(),
        not_restored: Vec::new(),
    };
    let unknown = GroupCommitOutcome::Unknown {
        message: "E170013".into(),
        not_restored: Vec::new(),
    };
    assert!(!should_follow(&rejected) && !should_follow(&unknown));
    let said = result(&rejected);
    assert_eq!(said.title, "SVN 拒绝了这次提交");
    assert!(said.attention);
    let text = plain(&said);
    assert!(text.contains("磁盘已恢复原样") && text.contains("E165001: hook 拒绝"));
    let said = result(&unknown);
    assert_eq!(said.title, "拿不准这次提交有没有到服务器");
    assert!(plain(&said).contains("「恢复」"));
}

#[test]
fn a_locked_working_copy_says_nothing_was_touched() {
    let waiting = |rev| {
        result(&GroupCommitOutcome::Waiting {
            rev,
            not_restored: Vec::new(),
        })
    };
    let said = waiting(None);
    assert_eq!(said.title, "工作副本还锁着，先没动磁盘");
    assert!(!said.summary.contains("磁盘已恢复原样"));
    for part in ["什么都没动", "「恢复」", "别的组的改动"] {
        assert!(said.summary.contains(part), "{part}");
    }
    let said = waiting(Some(1251));
    assert_eq!(said.title, "已提交 r1251，但工作副本还锁着");
    assert!(said.summary.contains("换回去"));
}
