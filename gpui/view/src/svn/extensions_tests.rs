#![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言

use jkk_core::engine::svn_extend::Listed;
use jkk_core::engine::svn_health::Health;
use jkk_core::engine::svn_init::RebuildReport;
use jkk_core::engine::svn_sync::{BaseMapSummary, SyncStatus};

use super::*;
use crate::svn::tests::status;

fn listed<T>(total: usize, paths: Vec<T>) -> Listed<T> {
    Listed { total, paths }
}

fn preview() -> ExtensionsPreview {
    ExtensionsPreview {
        current: vec![".cs".into()],
        added: vec![".md".into()],
        files: 0,
        modified: listed(0, vec![]),
        svn_added: listed(0, vec![]),
        unversioned: 0,
        blocking: listed(0, vec![]),
    }
}

#[test]
fn input_is_split_on_any_separator() {
    assert_eq!(
        parse_input(".md, .json，.txt、.xml；.yml\n.ini  .cfg"),
        [".md", ".json", ".txt", ".xml", ".yml", ".ini", ".cfg"]
    );
    assert_eq!(
        parse_input("md *.json cs.meta"),
        [".md", ".json", ".cs.meta"]
    );
    assert_eq!(parse_input(".md .MD md"), [".md"]);
    assert!(parse_input("  ， 、 ").is_empty());
}

#[test]
fn what_the_engine_must_explain_is_passed_on() {
    assert_eq!(parse_input("*"), ["*"]);
    assert_eq!(parse_input("．md"), [".．md"]);
}

#[test]
fn the_preview_says_how_each_kind_will_show_up() {
    assert!(preview_lines(&preview())[0].contains("现在没有扩展名为 .md 的文件"));
    let lines = preview_lines(&ExtensionsPreview {
        files: 12,
        modified: listed(3, vec!["a.md".into()]),
        svn_added: listed(2, vec!["b.md".into()]),
        unversioned: 4,
        ..preview()
    });
    assert_eq!(lines.len(), 4);
    assert!(lines[0].contains("12 个文件"));
    assert!(lines[1].contains("3 个你本地改过"));
    assert!(lines[2].contains("2 个已 svn add"));
    assert!(lines[3].contains("4 个不在 SVN 里"));
    let clean = ExtensionsPreview {
        files: 5,
        ..preview()
    };
    assert_eq!(preview_lines(&clean).len(), 1);
}

#[test]
fn svn_states_are_translated() {
    assert_eq!(blocking_label("missing"), "丢失");
    assert_eq!(blocking_label("weird"), "weird");
}

#[test]
fn nothing_is_taken_in_while_something_else_is_pending() {
    let of = |status| Facts {
        status: Some(status),
        ..Facts::default()
    };
    assert_eq!(extend_blocked(&of(status(SyncVerdict::InSync))), None);
    // 还没有结论：交给引擎
    assert_eq!(extend_blocked(&Facts::default()), None);
    let behind = SyncStatus {
        head_behind_base: true,
        ..status(SyncVerdict::InSync)
    };
    assert!(extend_blocked(&of(behind)).unwrap().contains("跟进"));
    let locked = SyncVerdict::WcLocked { dirs: vec![] };
    assert!(extend_blocked(&of(status(locked))).is_some());
    let running = Facts {
        sync: Sync::Running(None),
        ..Facts::default()
    };
    assert!(extend_blocked(&running).is_some());
    let gone = Facts {
        baseline_missing: true,
        ..Facts::default()
    };
    assert!(extend_blocked(&gone).unwrap().contains("svn/base"));
    let old = Facts {
        old_eol: true,
        ..of(status(SyncVerdict::InSync))
    };
    assert!(extend_blocked(&old).unwrap().contains("行尾"));
}

#[test]
fn the_result_names_what_was_added() {
    let said = appended(&AppendReport {
        extensions: vec![".cs".into(), ".md".into()],
        added: vec![".md".into()],
        rebuild: RebuildReport {
            node_rev: 7,
            old_baseline: "old".into(),
            new_baseline: "new".into(),
            health: Health::Verified {
                rev: 7,
                unverified: vec![],
            },
            base: BaseMapSummary {
                floor: 7,
                newer: 0,
                gone: 0,
            },
        },
    });
    assert_eq!(said.title, "已纳入 .md");
    assert!(!said.attention);
    assert!(said.sheet.unwrap().plain().contains(".cs、.md"));
}
