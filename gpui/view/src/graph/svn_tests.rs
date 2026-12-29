#![allow(clippy::unwrap_used, clippy::indexing_slicing)] // 测试里 unwrap 即断言

use super::*;
use crate::graph::test_support::r;

fn at(rev: u64, date: &str) -> CachedRev {
    CachedRev {
        rev,
        author: "someone".into(),
        date: date.into(),
        message: format!("r{rev}"),
    }
}

fn svn(rev: u64) -> CachedRev {
    at(rev, "2026-09-15T15:21:22.337313Z")
}

/// 没有读权限的 revision：引擎给的三个字段都是空串。
fn hidden_rev(rev: u64) -> CachedRev {
    CachedRev {
        author: String::new(),
        message: String::new(),
        ..at(rev, "")
    }
}

fn revs<const N: usize>(list: [u64; N]) -> Vec<CachedRev> {
    list.map(svn).to_vec()
}

/// 引擎给的说明只有标题，基线标记已经解析成字段。测试也只造这个样子。
fn git(id: &str, parents: &[&str]) -> CommitNode {
    CommitNode {
        author: "me".into(),
        time: 1_700_000_000,
        message: "work".into(),
        ..pseudo_commit(id, parents)
    }
}

fn baseline(id: &str, parents: &[&str], rev: u64) -> CommitNode {
    CommitNode {
        baseline_rev: Some(rev),
        ..git(id, parents)
    }
}

fn mixed(id: &str, parents: &[&str], floor: u64) -> CommitNode {
    CommitNode {
        baseline_floor: Some(floor),
        baseline_newer: Some(1),
        ..git(id, parents)
    }
}

/// `tips`：分支指着的提交。
fn run(revs: Vec<CachedRev>, commits: Vec<CommitNode>, tips: &[&str]) -> Spliced {
    let refs = tips.iter().map(|t| r(t, t, "branch")).collect();
    let out = splice(&revs, GraphData { commits, refs });
    // 每一次接合都不许留下连不上的父，子一定在父之上
    for (i, c) in out.commits.iter().enumerate() {
        for p in &c.parents {
            let row = out.commits.iter().position(|n| &n.id == p);
            assert!(row.is_some_and(|row| row > i), "{} → {p}", c.id);
        }
    }
    out
}

fn ids(s: &Spliced) -> Vec<&str> {
    s.commits.iter().map(|c| c.id.as_str()).collect()
}

fn parents<'a>(s: &'a Spliced, id: &str) -> &'a [String] {
    &s.commits.iter().find(|c| c.id == id).unwrap().parents
}

fn delivered_ids<'a>(s: &'a Spliced, id: &str) -> Vec<&'a str> {
    let list = &s.nodes[id].delivered;
    list.iter().map(|c| c.id.as_str()).collect()
}

#[test]
fn revisions_become_a_chain_even_with_holes() {
    let out = run(revs([9, 4, 1]), vec![], &[]);
    assert_eq!(ids(&out), ["svn:9", "svn:4", "svn:1"]);
    assert_eq!(parents(&out, "svn:9"), ["svn:4"]);
    assert!(parents(&out, "svn:1").is_empty());
    assert_eq!(out.nodes["svn:9"].rev, 9);
    assert!(run(vec![], vec![], &[]).commits.is_empty());
}

#[test]
fn a_baseline_is_replaced_by_its_revision() {
    let out = run(
        revs([3, 2]),
        vec![git("aaa", &["bbb"]), baseline("bbb", &["ccc"], 3)],
        &["aaa"],
    );
    assert_eq!(ids(&out), ["aaa", "svn:3", "svn:2"]);
    assert_eq!(parents(&out, "aaa"), ["svn:3"]);
}

#[test]
fn a_baseline_whose_revision_is_not_here_yet_shows_itself() {
    let out = run(
        revs([2]),
        vec![git("aaa", &["bbb"]), baseline("bbb", &[], 99)],
        &["aaa"],
    );
    assert_eq!(parents(&out, "aaa"), ["bbb"]);
    assert_eq!(out.refs[0].hash, "aaa");
    assert_eq!(out.missing, Some(99));
}

#[test]
fn ordinary_parents_stay_and_merges_are_rewritten_one_by_one() {
    let out = run(
        revs([5]),
        vec![
            git("merge", &["aaa", "bbb"]),
            git("aaa", &["old"]),
            baseline("bbb", &[], 5),
            git("old", &[]),
        ],
        &["merge"],
    );
    assert_eq!(parents(&out, "merge"), ["aaa", "svn:5"]);
    assert_eq!(parents(&out, "aaa"), ["old"]);
}

#[test]
fn the_newest_of_two_baselines_for_one_revision_counts() {
    let out = run(
        revs([4, 3]),
        vec![
            git("aaa", &["b1"]),
            baseline("b1", &["b0"], 4),
            baseline("b0", &["b3"], 4),
            baseline("b3", &[], 3),
        ],
        &["aaa"],
    );
    assert_eq!(ids(&out), ["aaa", "svn:4", "svn:3"]);
    assert_eq!(out.nodes["svn:4"].baseline.as_deref(), Some("b1"));
}

#[test]
fn both_histories_are_interleaved_by_time_but_never_child_below_parent() {
    let secs = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_second();
    let when = |c: CommitNode, s: &str| CommitNode { time: secs(s), ..c };
    let out = run(
        vec![at(3, "2026-10-11T08:00:00Z"), at(2, "2026-10-11T06:00:00Z")],
        vec![
            // 本地时钟偏慢：比它的父还早
            when(git("slow", &["B3"]), "2026-10-11T07:30:00Z"),
            when(git("old", &["B2"]), "2026-10-11T07:00:00Z"),
            baseline("B3", &["B2"], 3),
            baseline("B2", &[], 2),
        ],
        &["slow", "old"],
    );
    assert_eq!(ids(&out), ["slow", "svn:3", "old", "svn:2"]);
}

/// local → B3 → many → B2 → classA → B1：交付录的基线以交付的提交为父。
fn deliveries() -> Vec<CommitNode> {
    vec![
        git("local", &["B3"]),
        baseline("B3", &["many"], 3),
        git("many", &["B2"]),
        baseline("B2", &["classA"], 2),
        git("classA", &["B1"]),
        baseline("B1", &[], 1),
    ]
}

#[test]
fn delivered_commits_move_into_their_revision() {
    let out = run(revs([3, 2, 1]), deliveries(), &["local"]);
    assert_eq!(ids(&out), ["local", "svn:3", "svn:2", "svn:1"]);
    assert_eq!(delivered_ids(&out, "svn:3"), ["many"]);
    // 整条提交原样留着：详情里点开要用
    assert_eq!(out.nodes["svn:3"].delivered[0].parents, ["B2"]);
    assert_eq!(delivered_ids(&out, "svn:2"), ["classA"]);
    assert!(out.nodes["svn:1"].delivered.is_empty());
    assert_eq!(out.missing, None);
}

#[test]
fn a_whole_series_goes_to_one_revision() {
    let out = run(
        revs([2, 1]),
        vec![
            git("top", &["B2"]),
            baseline("B2", &["c2"], 2),
            git("c2", &["c1"]),
            git("c1", &["B1"]),
            baseline("B1", &[], 1),
        ],
        &["top"],
    );
    assert_eq!(ids(&out), ["top", "svn:2", "svn:1"]);
    assert_eq!(delivered_ids(&out, "svn:2"), ["c2", "c1"]);
}

#[test]
fn a_delivered_commit_some_branch_still_needs_stays() {
    // 分支直接指着
    let out = run(revs([3, 2, 1]), deliveries(), &["local", "classA"]);
    assert_eq!(ids(&out).iter().filter(|i| **i == "classA").count(), 1);
    assert!(!ids(&out).contains(&"many"));
    assert!(out.nodes["svn:2"].delivered.is_empty());
    // 另一条分支从它上面长出来
    let out = run(
        revs([2, 1]),
        vec![
            git("top", &["B2"]),
            git("side", &["c1"]),
            baseline("B2", &["c1"], 2),
            git("c1", &["B1"]),
            baseline("B1", &[], 1),
        ],
        &["top", "side"],
    );
    assert_eq!(parents(&out, "side"), ["c1"]);
}

#[test]
fn nothing_is_hidden_in_a_revision_that_is_not_here_yet() {
    let out = run(revs([3, 1]), deliveries(), &["local"]);
    assert!(ids(&out).contains(&"classA"));
    // B2 是基线，不是谁交付的提交，不跟着收进 r3
    assert_eq!(delivered_ids(&out, "svn:3"), ["many"]);
    assert!(ids(&out).contains(&"B2"));
}

#[test]
fn a_colleague_committing_right_after_does_not_get_my_commits() {
    let commits = || {
        vec![
            git("top", &["B3"]),
            CommitNode {
                delivered_rev: Some(2),
                ..baseline("B3", &["mine"], 3)
            },
            git("mine", &["B1"]),
            baseline("B1", &[], 1),
        ]
    };
    let out = run(revs([3, 2, 1]), commits(), &["top"]);
    assert_eq!(delivered_ids(&out, "svn:2"), ["mine"]);
    assert!(out.nodes["svn:3"].delivered.is_empty());
    // 真正交付的那个还没拉到：不收起
    let out = run(revs([3, 1]), commits(), &["top"]);
    assert!(ids(&out).contains(&"mine"));
}

#[test]
fn a_mixed_baseline_stays_as_a_commit_on_the_svn_line() {
    let out = run(
        revs([12, 11, 10]),
        vec![
            git("w", &["M2"]),
            mixed("M2", &["M1"], 10),
            mixed("M1", &["B10"], 10),
            baseline("B10", &["B9"], 10),
        ],
        &["w", "M2"],
    );
    assert_eq!(parents(&out, "M2"), ["M1"]);
    assert_eq!(parents(&out, "M1"), ["svn:10"]);
    // 之后的工作提交不算任何 revision 的
    assert!(out.nodes.values().all(|n| n.delivered.is_empty()));
    // 它也不冒充 r11 的基线
    assert_eq!(out.nodes["svn:11"].gap(), Some(Gap::Own));
}

#[test]
fn a_superseded_mixed_baseline_is_hidden_but_is_nobodys_delivery() {
    let commits = || {
        vec![
            git("w", &["B20"]),
            baseline("B20", &["c"], 20),
            git("c", &["M"]),
            mixed("M", &["B10"], 10),
            baseline("B10", &[], 10),
        ]
    };
    let out = run(revs([20, 10]), commits(), &["w"]);
    assert_eq!(ids(&out), ["w", "svn:20", "svn:10"]);
    assert_eq!(delivered_ids(&out, "svn:20"), ["c"]);
    let scope = out.nodes["svn:20"].diff_scope();
    assert_eq!(scope.as_deref(), Some("range:B10..B20"));
    // 取代它的那个 revision 还没拉到，或还有分支骑着：照常显示
    let out = run(revs([10]), commits(), &["w"]);
    assert_eq!(parents(&out, "M"), ["svn:10"]);
    let out = run(revs([20, 10]), commits(), &["w", "M"]);
    assert_eq!(parents(&out, "M"), ["svn:10"]);
}

#[test]
fn a_mixed_baseline_falls_back_to_its_floor_only_when_cut_off() {
    // 初始化录的没有父
    let out = run(revs([4, 3]), vec![mixed("M", &[], 3)], &["M"]);
    assert_eq!(parents(&out, "M"), ["svn:3"]);
    // 父基线的 revision 没拉到：它还在图上，照常接着
    let cut = || vec![mixed("M", &["B10"], 11), baseline("B10", &[], 10)];
    let out = run(revs([12, 11]), cut(), &["M"]);
    assert_eq!(parents(&out, "M"), ["B10"]);
    // 连得上时不改接
    let out = run(revs([12, 11, 10]), cut(), &["M"]);
    assert_eq!(parents(&out, "M"), ["svn:10"]);
    // floor 也没有
    let out = run(revs([12]), vec![mixed("M", &[], 3)], &["M"]);
    assert!(parents(&out, "M").is_empty());
}

#[test]
fn changes_are_known_only_between_two_neighbouring_baselines() {
    let out = run(
        revs([4, 3, 2, 1]),
        vec![
            git("top", &["B4"]),
            baseline("B4", &["B3"], 4),
            baseline("B3", &["B1"], 3),
            baseline("B1", &[], 1),
        ],
        &["top"],
    );
    let node = |id: &str| &out.nodes[id];
    assert_eq!(node("svn:4").diff_scope().unwrap(), "range:B3..B4");
    assert_eq!(node("svn:4").gap(), None);
    // r2 是同事的：不能拿 r1 的基线去比，那会把 r2 的改动也算进 r3
    assert_eq!(node("svn:3").diff_scope(), None);
    assert_eq!(node("svn:3").gap(), Some(Gap::Previous));
    assert_eq!(node("svn:2").gap(), Some(Gap::Own));
}

#[test]
fn refs_on_a_baseline_follow_it_and_the_others_do_not_move() {
    let out = run(
        revs([4, 0]),
        vec![
            git("aaa", &["bbb"]),
            baseline("bbb", &[], 4),
            mixed("M", &[], 4),
            // revision 0 也是基线
            baseline("zero", &[], 0),
        ],
        &["aaa", "bbb", "M", "zero"],
    );
    let at: Vec<&str> = out.refs.iter().map(|r| r.hash.as_str()).collect();
    assert_eq!(at, ["aaa", "svn:4", "M", "svn:0"]);
    // 没拉到的，标签留在它自己那一行
    let out = run(vec![], vec![baseline("bbb", &[], 4)], &["bbb"]);
    assert_eq!((ids(&out), out.refs[0].hash.as_str()), (vec!["bbb"], "bbb"));
}

#[test]
fn a_revision_without_a_time_borrows_one_for_sorting_only() {
    let secs = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_second();
    let (late, early) = ("2026-11-10T08:00:00Z", "2026-11-09T00:00:00Z");
    let got = |list: Vec<CachedRev>| times(&list);
    // 先借更早的，连着几条也一样
    assert_eq!(
        got(vec![
            at(12, late),
            hidden_rev(11),
            hidden_rev(10),
            at(9, early)
        ]),
        [
            (secs(late), false),
            (secs(early), true),
            (secs(early), true),
            (secs(early), false)
        ]
    );
    // 最老的一条借更新的；一条都没有就是 0
    assert_eq!(
        got(vec![at(12, late), hidden_rev(11)])[1],
        (secs(late), true)
    );
    assert_eq!(
        got(vec![hidden_rev(2), hidden_rev(1)]),
        [(0, true), (0, true)]
    );
}

#[test]
fn older_local_commits_do_not_cut_the_line_at_a_hidden_revision() {
    let old = |id: &str, parent: &str| CommitNode {
        time: "2026-10-30T00:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second(),
        ..git(id, &[parent])
    };
    let out = run(
        vec![
            at(64, "2026-11-10T08:00:00Z"),
            hidden_rev(61),
            at(60, "2026-11-10T07:00:00Z"),
            at(10, "2026-10-20T00:00:00Z"),
        ],
        vec![old("k2", "k1"), old("k1", "b10"), baseline("b10", &[], 10)],
        &["k2"],
    );
    assert_eq!(
        ids(&out),
        ["svn:64", "svn:61", "svn:60", "k2", "k1", "svn:10"]
    );
}

#[test]
fn mixed_baselines_say_what_is_mixed() {
    let label = |newer, gone| {
        mixed_baseline_label(&CommitNode {
            baseline_newer: newer,
            baseline_gone: gone,
            ..mixed("M", &[], 0)
        })
    };
    let newer = "svn/base：r0 + 2 个文件在更新的 revision";
    assert_eq!(label(Some(2), None).as_deref(), Some(newer));
    assert_eq!(
        label(Some(2), Some(1)),
        Some(format!("{newer}，1 个文件已删除"))
    );
    let gone = "svn/base：r0 + 3 个文件已删除";
    assert_eq!(label(Some(0), Some(3)).as_deref(), Some(gone));
    assert_eq!(mixed_baseline_label(&baseline("b", &[], 3)), None);
}

#[test]
fn delivered_commits_are_listed_unless_that_only_repeats_the_message() {
    let dc = |message: &str| CommitNode {
        message: message.into(),
        ..git("c", &["B"])
    };
    let node = |delivered: Vec<CommitNode>, base: Option<&str>| SvnNode {
        rev: 12,
        baseline: Some("B12".into()),
        diff_base: base.map(str::to_string),
        delivered,
        ..SvnNode::default()
    };
    let listed = |n: SvnNode, message: &str| n.delivered_note(message).len();
    assert_eq!(
        listed(
            node(vec![dc("修 登录")], Some("B11")),
            "修\r\n登录\r\n\r\n正文"
        ),
        0
    );
    assert_eq!(listed(node(vec![dc("修登录")], Some("B11")), "改写过"), 1);
    // 这里看不到改动：点开它是唯一的入口
    assert_eq!(listed(node(vec![dc("修登录")], None), "修登录"), 1);
    let two = vec![dc("修登录"), dc("另一个")];
    assert_eq!(listed(node(two, Some("B11")), "修登录"), 2);
    assert_eq!(listed(node(vec![], None), "修登录"), 0);
}

/// 交付录的基线和它的父内容相同，文件历史里不会列它：要知道改动在哪些提交里。
#[test]
fn a_revision_knows_the_commits_that_went_into_it() {
    // classA 还有分支指着，照常画在图上，但 r2 的改动就在它里面
    let out = run(revs([3, 2, 1]), deliveries(), &["local", "classA"]);
    let two = &out.nodes["svn:2"];
    assert!(two.delivered.is_empty());
    assert_eq!(
        two.contents,
        [two.baseline.clone().unwrap(), "classA".into()]
    );
    let three = &out.nodes["svn:3"];
    assert_eq!(three.contents[1..], ["many".to_string()]);
}

#[test]
fn every_baseline_of_a_rebuilt_revision_leads_to_it() {
    let commits = vec![baseline("b1", &[], 4), baseline("b0", &[], 4)];
    let out = run(revs([4]), commits, &["b1", "b0"]);
    assert_eq!(out.nodes["svn:4"].baseline.as_deref(), Some("b1"));
    for b in ["b1", "b0"] {
        assert_eq!(out.baselines[b], "svn:4");
    }
}

#[test]
fn a_message_that_starts_with_a_blank_line_keeps_its_title() {
    let mut rev = svn(4);
    rev.message = "\r\n\nfix login\n\nbody\n".into();
    let out = run(vec![rev], vec![], &[]);
    assert_eq!(out.commits[0].message, "fix login\n\nbody\n");
}
