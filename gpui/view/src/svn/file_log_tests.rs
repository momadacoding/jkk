use std::collections::BTreeMap;

use jkk_core::engine::file_history::{BaselineInfo, BlameCommit, BlameLine, EntrySvn};

use super::*;

fn oid(c: &str) -> String {
    c.repeat(40)
}

fn entry(id: &str, svn: Option<EntrySvn>) -> FileHistoryEntry {
    FileHistoryEntry {
        id: oid(id),
        parents: Vec::new(),
        author: "me".into(),
        time: 100,
        subject: "s".into(),
        path: "Code/A.cs".into(),
        old_path: None,
        status: "modified".into(),
        svn,
    }
}

fn base(file_rev: u64, delivered_rev: Option<u64>) -> Option<EntrySvn> {
    Some(EntrySvn {
        baseline: Some(BaselineInfo {
            file_rev,
            floor: file_rev,
            delivered_rev,
        }),
        delivered: None,
    })
}

fn local(state: DeliveredState) -> Option<EntrySvn> {
    Some(EntrySvn {
        baseline: None,
        delivered: Some(state),
    })
}

fn rev(rev: u64) -> SvnRevEntry {
    SvnRevEntry {
        rev,
        author: format!("u{rev}"),
        date: "2026-11-20T00:00:00.000000Z".into(),
        message: format!("m{rev}"),
    }
}

fn page(groups: &[(&str, &[u64])], cursor: Option<Cursor>) -> SvnHistoryPage {
    let of = |(id, revs): &(&str, &[u64])| (oid(id), revs.iter().map(|r| rev(*r)).collect());
    SvnHistoryPage {
        groups: groups.iter().map(of).collect::<BTreeMap<_, _>>(),
        cursor,
        error: None,
    }
}

fn cursor(group: usize, next_top: u64) -> Option<Cursor> {
    Some(Cursor {
        group,
        peg_path: "Code/A.cs".into(),
        peg_rev: next_top,
        next_top,
    })
}

fn failed(code: &str) -> SvnFetchError {
    SvnFetchError {
        code: code.into(),
        message: "x".into(),
    }
}

/// 一条没交付的、一条交付成 r32 的，两条基线 r30、r10。
fn entries() -> Vec<FileHistoryEntry> {
    vec![
        entry("1", local(DeliveredState::Undelivered)),
        entry("2", local(DeliveredState::Delivered { rev: 32 })),
        entry("3", base(30, Some(28))),
        entry("4", None),
        entry("5", base(10, None)),
    ]
}

#[test]
fn only_baselines_are_asked_about_and_delivered_revisions_are_left_out() {
    let ask = SvnLog::new(&entries()).begin().unwrap();
    let groups: Vec<_> = ask.groups.iter().map(|g| (&g.id, g.file_rev)).collect();
    assert_eq!(groups, [(&oid("3"), 30), (&oid("5"), 10)]);
    assert_eq!(ask.hidden, [28, 32]);
    assert_eq!(ask.cursor.map(|c| (c.group, c.next_top)), Some((0, 30)));
    // 纯 git 仓库、从没进过基线的文件：不去问 SVN
    assert!(SvnLog::new(&[entry("1", None)]).begin().is_none());
}

#[test]
fn revisions_are_listed_under_their_baseline() {
    let list = entries();
    let mut log = SvnLog::new(&list);
    assert!(log.begin().is_some());
    // 在查的时候不再问一次
    assert!(log.begin().is_none());
    assert_eq!(log.rows(&list).len(), 6);
    assert_eq!(log.status(&oid("3")).as_deref(), Some("正在读取 SVN 日志…"));
    log.took(Ok(page(&[("3", &[30, 25])], cursor(0, 24))));
    use Row::{Entry, More, Revision};
    assert_eq!(
        log.rows(&list),
        [
            Entry(0),
            Entry(1),
            Entry(2),
            Revision(0, 0),
            Revision(0, 1),
            Entry(3),
            Entry(4),
            More
        ]
    );
    let status = |log: &SvnLog, id| log.status(&oid(id));
    assert_eq!(status(&log, "3").as_deref(), Some("已加载 2 次 SVN 提交…"));
    assert_eq!(status(&log, "5").as_deref(), Some("SVN 明细还没加载"));
    assert_eq!(status(&log, "4"), None);

    // 重叠的只留一条
    assert!(log.begin().is_some());
    log.took(Ok(page(&[("3", &[25, 21]), ("5", &[10])], None)));
    assert_eq!(status(&log, "3").as_deref(), Some("3 次 SVN 提交"));
    assert_eq!(status(&log, "5").as_deref(), Some("1 次 SVN 提交"));
    assert!(!log.rows(&list).contains(&More));
    assert!(log.begin().is_none());
    assert_eq!(log.messages()[&21], "m21");
    let pick = log.pick_of(Revision(1, 0), &list);
    let baseline = oid("5");
    assert_eq!(pick, Some(Pick::Revision { baseline, rev: 10 }));
}

#[test]
fn a_failed_page_can_be_asked_again_from_the_same_place() {
    let list = entries();
    let mut log = SvnLog::new(&list);
    log.begin();
    log.took(Err(failed("svn_cli")));
    assert_eq!(log.status(&oid("3")).as_deref(), Some("没取到 SVN 明细"));
    assert_eq!(log.rows(&list).last(), Some(&Row::More));
    let again = log.begin().unwrap();
    assert_eq!(again.cursor.map(|c| c.next_top), Some(30));
    assert!(log.error.is_none());
    // 第一组查完、第二组没查成
    log.took(Ok(SvnHistoryPage {
        error: Some(failed("svn_unreachable")),
        ..page(&[("3", &[30])], cursor(1, 10))
    }));
    assert_eq!(log.status(&oid("3")).as_deref(), Some("1 次 SVN 提交"));
    assert_eq!(log.status(&oid("5")).as_deref(), Some("没取到 SVN 明细"));
}

#[test]
fn a_baseline_whose_revisions_are_all_shown_as_commits_says_nothing() {
    let mut log = SvnLog::new(&entries());
    log.begin();
    log.took(Ok(page(&[], None)));
    assert_eq!(log.status(&oid("3")), None);
}

#[test]
fn a_new_local_commit_does_not_throw_away_what_is_loaded() {
    let mut list = entries();
    let old = SvnLog::new(&list);
    list.insert(0, entry("9", local(DeliveredState::Undelivered)));
    assert!(old.same_question(&SvnLog::new(&list)));
    list.insert(1, entry("8", base(40, None)));
    assert!(!old.same_question(&SvnLog::new(&list)));
}

#[test]
fn a_new_baseline_keeps_what_is_loaded_under_the_others() {
    let mut list = entries();
    let mut old = SvnLog::new(&list);
    old.begin();
    old.took(Ok(page(&[("3", &[30, 25]), ("5", &[10, 7])], cursor(1, 6))));
    // 来了 r40，r25 又由本地提交代表了
    list.insert(0, entry("8", base(40, None)));
    list.insert(0, entry("9", local(DeliveredState::Delivered { rev: 25 })));
    let mut log = SvnLog::new(&list);
    log.carry(&old);
    assert!(log.find(&oid("3"), 30).is_some());
    assert!(log.find(&oid("3"), 25).is_none());
    assert!(log.find(&oid("5"), 7).is_some());
    assert_eq!(log.status(&oid("3")).as_deref(), Some("1 次 SVN 提交"));
    // 先查新的那组，查完直接接着最老那组没查的往下
    let ask = log.begin().unwrap().cursor.unwrap();
    assert_eq!((ask.group, ask.next_top), (0, 40));
    log.took(Ok(page(&[("8", &[40])], cursor(1, 30))));
    let ask = log.begin().unwrap().cursor.unwrap();
    assert_eq!((ask.group, ask.next_top), (2, 6));
    log.took(Ok(page(&[("5", &[2])], None)));
    assert_eq!(log.status(&oid("5")).as_deref(), Some("3 次 SVN 提交"));

    // 两条基线之间插进一条：范围变了的那组要重查
    let mut list = entries();
    list.insert(4, entry("7", base(20, None)));
    let mut log = SvnLog::new(&list);
    log.carry(&old);
    assert_eq!(log.find(&oid("3"), 30), None);
    assert!(log.find(&oid("5"), 7).is_some());
}

#[test]
fn a_revision_clicked_in_blame_goes_to_the_closest_thing_listed() {
    let list = entries();
    let mut log = SvnLog::new(&list);
    log.begin();
    log.took(Ok(page(&[("3", &[30])], cursor(0, 29))));
    let go = |rev| log.pick_for(rev, &oid("5"), &list);
    let baseline = oid("3");
    assert_eq!(go(30), Some(Pick::Revision { baseline, rev: 30 }));
    // 我自己交付的：看那个本地提交
    assert_eq!(go(32), Some(Pick::Commit(oid("2"))));
    // 还没加载到
    assert_eq!(go(4), Some(Pick::Commit(oid("5"))));
    assert_eq!(log.pick_for(4, &oid("7"), &list), None);
}

/// `lines`：提交、路径、在那个提交里的行号。`baselines`：哪些提交是基线、在哪个 revision。
fn blame(lines: &[(&str, &str, u32)], baselines: &[(&str, u64)]) -> BlameData {
    let commit = |id: &str| BlameCommit {
        author: "me".into(),
        time: 1,
        summary: "s".into(),
        previous: None,
        baseline: baselines.iter().find(|b| b.0 == id).map(|b| BaselineInfo {
            file_rev: b.1,
            floor: b.1,
            delivered_rev: None,
        }),
        delivered: None,
    };
    let line = |(ix, (id, path, orig)): (usize, &(&str, &str, u32))| BlameLine {
        commit: oid(id),
        orig_line: *orig,
        final_line: ix as u32 + 1,
        orig_path: path.to_string(),
        content: String::new(),
    };
    BlameData {
        lines: lines.iter().enumerate().map(line).collect(),
        commits: lines.iter().map(|l| (oid(l.0), commit(l.0))).collect(),
        binary: false,
        truncated: false,
        total_lines: lines.len(),
    }
}

#[test]
fn the_eight_baselines_with_most_lines_are_looked_up() {
    let ids = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "a"];
    let baselines: Vec<_> = ids.iter().zip(1..).map(|(id, n)| (*id, n)).collect();
    let lines: Vec<_> = baselines
        .iter()
        .flat_map(|(id, n)| (1..=*n as u32).map(move |at| (*id, "Code/A.cs", at)))
        .collect();
    let found = overlay_targets(&blame(&lines, &baselines));
    let revs: Vec<u64> = found.iter().map(|t| t.file_rev).collect();
    assert_eq!(revs, [10, 9, 8, 7, 6, 5, 4, 3]);
}

#[test]
fn commits_and_pending_lines_are_not_looked_up() {
    let data = blame(&[("b", "A", 1), ("c", "A", 2), ("0", "A", 3)], &[("b", 5)]);
    let found = overlay_targets(&data);
    assert_eq!(found.len(), 1);
    assert_eq!((&found[0].baseline_id, found[0].file_rev), (&oid("b"), 5));
}

#[test]
fn baseline_lines_get_their_real_author_by_original_line_number() {
    let data = blame(
        &[("b", "A", 2), ("b", "A", 1), ("c", "A", 1), ("d", "A", 4)],
        &[("b", 5), ("d", 3)],
    );
    let targets = overlay_targets(&data);
    let who = |rev| BlameRevAuthor {
        rev,
        author: "ann".into(),
        date: "d".into(),
    };
    let mapped = OverlayResult::Mapped {
        lines: vec![Some(who(2)), Some(who(5))],
    };
    let last = OverlayResult::Mapped {
        lines: vec![None, None, None, Some(who(1))],
    };
    let all = apply_overlay(&data, &targets, &[mapped.clone(), last]);
    use Source::{Baseline, Git, Svn};
    assert_eq!(all.lines, [Svn(who(5)), Svn(who(2)), Git, Svn(who(1))]);
    assert_eq!((all.unmapped, all.failure), (0, None));

    // 对不上的、没查的保持基线；没查成的另外说原因
    let mismatch = OverlayResult::Mismatch {
        svn_lines: 1,
        git_lines: 3,
    };
    let error = failed("svn_unreachable");
    let error = OverlayResult::Failed { error };
    let some = apply_overlay(&data, &targets, &[mismatch, error]);
    assert_eq!(some.lines, [Baseline, Baseline, Git, Baseline]);
    assert_eq!(some.unmapped, 2);
    assert_eq!(
        some.failure.map(|e| e.code).as_deref(),
        Some("svn_unreachable")
    );
    let short = apply_overlay(&data, &targets, &[mapped]);
    assert_eq!((&short.lines[3], short.unmapped), (&Baseline, 1));
}
