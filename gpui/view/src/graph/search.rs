//! 在图上搜提交：命中的标亮、能跳过去，不拿掉别的行（拿掉就断了父子关系，线没法画）。
//! 移植自 `src/engine/commitSearch.ts`（测试对应 `tests/vitest/commitSearch.test.ts`）。
//!
//! 只搜读进图里的提交，说明也只有标题。

use std::collections::HashMap;

use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::refs::RefPointer;

use super::owners::WORKDIR_ID;
use super::svn::SvnNode;

/// 提交号至少打这么多位才拿去比：再短的话 `add` 会命中一堆提交号。
const MIN_HASH: usize = 4;

/// 一行能被搜到的内容，与图上的行一一对应。
pub struct Entry {
    /// 标题、作者、ref 名，小写，换行隔开：词里没有换行，不会跨着拼出命中
    text: String,
    /// SVN 节点没有自己的，放的是收进去的本地提交的
    hashes: Vec<String>,
    rev: Option<u64>,
    /// 改过的文件，小写，换行隔开。还没读到时为空
    paths: String,
}

/// 按空白拆词。没有词是「没在搜」，不是「全部命中」。
pub fn terms(raw: &str) -> Vec<String> {
    raw.to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// `paths`：提交 → 它改过的文件；`rev_paths`：SVN revision → 它改过的文件。收进 SVN 节点的本地提交不在图上，搜到它们就是搜到那个节点。
pub fn index(
    commits: &[CommitNode],
    refs: &[RefPointer],
    svn: &HashMap<String, SvnNode>,
    paths: &HashMap<String, Vec<String>>,
    rev_paths: &HashMap<u64, Vec<String>>,
) -> Vec<Entry> {
    let mut names: HashMap<&str, Vec<&str>> = HashMap::new();
    for r in refs {
        names.entry(&r.hash).or_default().push(&r.name);
    }
    let entry = |c: &CommitNode| {
        // 工作区那一行不是提交
        if c.id == WORKDIR_ID {
            return Entry {
                text: String::new(),
                hashes: Vec::new(),
                rev: None,
                paths: String::new(),
            };
        }
        let mut parts = vec![c.message.as_str(), &c.author];
        parts.extend(names.get(c.id.as_str()).into_iter().flatten());
        let node = svn.get(&c.id);
        let folded = node.map(|n| n.delivered.as_slice()).unwrap_or_default();
        for f in folded {
            parts.extend([f.message.as_str(), &f.author]);
        }
        let own = node.is_none().then_some(c);
        let commits = || own.into_iter().chain(folded);
        let files = commits().filter_map(|c| paths.get(&c.id));
        let files = files
            .chain(node.and_then(|n| rev_paths.get(&n.rev)))
            .flatten();
        let files: Vec<&str> = files.map(String::as_str).collect();
        Entry {
            text: parts.join("\n").to_lowercase(),
            hashes: commits().map(|c| c.id.to_lowercase()).collect(),
            rev: node.map(|n| n.rev),
            paths: files.join("\n").to_lowercase(),
        }
    };
    commits.iter().map(entry).collect()
}

/// 读 SVN 改动文件失败时的一句话。svn 的原文好几行、带完整地址，一行里放不下。
pub fn path_problem(message: &str) -> String {
    // 账号被拒时 svn 也会先报一行「连不上」，所以先认它
    const FORBIDDEN: [&str; 4] = ["E170001", "E215004", "E175013", "E220001"];
    const OFFLINE: [&str; 8] = [
        "E170013", "E175002", "E670002", "E731001", "E731004", "E120108", "E120171", "E170000",
    ];
    let has = |codes: &[&str]| codes.iter().any(|c| message.contains(c));
    if has(&FORBIDDEN) {
        return "SVN 账号没登录成功，或没有读权限".to_string();
    }
    if has(&OFFLINE) {
        return "连不上 SVN 服务器".to_string();
    }
    let mut lines = message.lines().map(str::trim);
    let first = lines.find(|l| !l.is_empty()).unwrap_or(message);
    match first.char_indices().nth(80) {
        Some((at, _)) => format!("{}…", &first[..at]),
        None => first.to_string(),
    }
}

/// 每个词都命中的行，按先后。
pub fn matches(index: &[Entry], terms: &[String]) -> Vec<usize> {
    if terms.is_empty() {
        return Vec::new();
    }
    let hit = |e: &Entry, t: &String| {
        e.text.contains(t.as_str())
            // 从资源管理器复制来的路径是反斜杠
            || e.paths.contains(&t.replace('\\', "/"))
            || (t.len() >= MIN_HASH && e.hashes.iter().any(|h| h.starts_with(t.as_str())))
            // 要整个号码：打 12 不该命中 r1234
            || e.rev.is_some_and(|rev| t.strip_prefix('r').unwrap_or(t) == rev.to_string())
    };
    let rows = index.iter().enumerate();
    rows.filter(|(_, e)| terms.iter().all(|t| hit(e, t)))
        .map(|(ix, _)| ix)
        .collect()
}

/// 从 `current` 往下（往上）找下一条命中，到头绕回。
/// `stay`：自己就是命中时不动。边打字边找时用它，不然每多打一个字就往下跳一条。
pub fn step(matches: &[usize], current: Option<usize>, back: bool, stay: bool) -> Option<usize> {
    let found = match current {
        None => None,
        Some(c) if stay && matches.contains(&c) => Some(c),
        Some(c) if back => matches.iter().rev().copied().find(|m| *m < c),
        Some(c) => matches.iter().copied().find(|m| *m > c),
    };
    let edge = if back {
        matches.last()
    } else {
        matches.first()
    };
    found.or(edge.copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::link::tests::{commit, pointer};

    const A: &str = "aaaa111111111111111111111111111111111111";
    const B: &str = "bbbb222222222222222222222222222222222222";

    fn found(query: &str) -> Vec<usize> {
        let mut a = commit(A, 2);
        (a.message, a.author) = ("Fix login redirect".into(), "Bob Smith".into());
        let mut b = commit(B, 1);
        (b.message, b.author) = ("加上搜索栏".into(), "Alice".into());
        let refs = [
            pointer("refs/heads/feat/search", B, "branch"),
            pointer("refs/tags/v1.2", A, "tag"),
        ];
        let paths = HashMap::from([(
            A.to_string(),
            vec!["src/Login.ts".to_string(), "docs/a.md".to_string()],
        )]);
        matches(
            &index(
                &[commit(WORKDIR_ID, 3), a, b],
                &refs,
                &HashMap::new(),
                &paths,
                &HashMap::new(),
            ),
            &terms(query),
        )
    }

    #[test]
    fn a_revision_is_found_by_number_and_by_what_went_into_it() {
        let node = SvnNode {
            rev: 1234,
            delivered: vec![CommitNode {
                message: "修登录".into(),
                ..commit(A, 1)
            }],
            ..SvnNode::default()
        };
        let svn = HashMap::from([("svn:1234".to_string(), node)]);
        let paths = HashMap::from([(A.to_string(), vec!["src/Login.ts".to_string()])]);
        let row = CommitNode {
            message: "合并".into(),
            ..commit("svn:1234", 1)
        };
        let files = HashMap::from([(1234, vec!["Code/图 1.prefab".to_string()])]);
        let index = index(&[row], &[], &svn, &paths, &files);
        for (query, hit) in [
            ("1234", true),
            ("R1234", true),
            ("123", false),
            ("svn:", false),
            ("修登录", true),
            ("aaaa", true),
            ("login.ts", true),
            // 不归 git 管的文件也搜得到
            ("code\\图", true),
        ] {
            assert_eq!(!matches(&index, &terms(query)).is_empty(), hit, "{query}");
        }
    }

    #[test]
    fn title_author_refs_and_files_are_searched() {
        for (query, want) in [
            ("LOGIN", vec![1]),
            ("bob", vec![1]),
            ("feat/search", vec![2]),
            ("v1.2", vec![1]),
            ("搜索", vec![2]),
            ("src\\login.ts", vec![1]),
            ("redirect a.md", vec![1]),
            ("a", vec![1, 2]),
            ("bob 搜索", vec![]),
            ("  ", vec![]),
        ] {
            assert_eq!(found(query), want, "{query}");
        }
    }

    #[test]
    fn a_failure_to_read_files_is_one_short_line() {
        let offline = "svn: E170013: Unable to connect\nsvn: E731001: No such host";
        assert_eq!(path_problem(offline), "连不上 SVN 服务器");
        let refused = "svn: E170013: Unable to connect\nsvn: E170001: Authorization failed";
        assert!(path_problem(refused).starts_with("SVN 账号"));
        assert_eq!(path_problem("\n  别的\n更多"), "别的");
        assert_eq!(path_problem(&"长".repeat(200)).chars().count(), 81);
    }

    #[test]
    fn nothing_matches_across_two_fields() {
        assert_eq!(found("redirectbob"), Vec::<usize>::new());
        assert_eq!(found("login.tsdocs"), Vec::<usize>::new());
    }

    #[test]
    fn a_hash_needs_four_letters_from_its_start() {
        assert_eq!(found("bbbb"), [2]);
        assert_eq!(found("bbb"), Vec::<usize>::new());
        assert_eq!(found("2222"), Vec::<usize>::new());
    }

    #[test]
    fn steps_wrap_around_and_stay_while_typing() {
        let m = [2, 5, 9];
        assert_eq!(step(&m, Some(5), false, false), Some(9));
        assert_eq!(step(&m, Some(9), false, false), Some(2));
        assert_eq!(step(&m, Some(5), true, false), Some(2));
        assert_eq!(step(&m, Some(1), true, false), Some(9));
        assert_eq!(step(&m, Some(5), false, true), Some(5));
        assert_eq!(step(&m, Some(6), false, true), Some(9));
        assert_eq!(step(&m, None, false, false), Some(2));
        assert_eq!(step(&m, None, true, false), Some(9));
        assert_eq!(step(&[], Some(1), false, false), None);
    }
}
