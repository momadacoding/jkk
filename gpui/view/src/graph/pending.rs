//! 当前分支上还没推到上游的提交，在图上标出来。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::graph::CommitNode;

/// `ours` 走得到、`theirs` 走不到的提交，同 `git log theirs..ours`。
/// `theirs` 不在图上时说不准，给空的。
pub fn not_in(commits: &[CommitNode], ours: &str, theirs: &str) -> HashSet<String> {
    let parents: HashMap<&str, &[String]> = commits
        .iter()
        .map(|c| (c.id.as_str(), c.parents.as_slice()))
        .collect();
    if ours == theirs || !parents.contains_key(theirs) {
        return HashSet::new();
    }
    let known = walk(&parents, theirs, &HashSet::new());
    let mine = walk(&parents, ours, &known);
    mine.into_iter().map(str::to_string).collect()
}

/// 从 `from` 往父提交走，遇到 `stop` 里的就不再往下。
fn walk<'a>(
    parents: &HashMap<&'a str, &'a [String]>,
    from: &str,
    stop: &HashSet<&str>,
) -> HashSet<&'a str> {
    let mut seen = HashSet::new();
    let mut todo = vec![from];
    while let Some(id) = todo.pop() {
        let Some((&id, list)) = parents.get_key_value(id) else {
            continue;
        };
        if !stop.contains(id) && seen.insert(id) {
            todo.extend(list.iter().map(String::as_str));
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::link::tests::commit;

    fn graph(edges: &[(&str, &[&str])]) -> Vec<CommitNode> {
        let node = |(id, parents): &(&str, &[&str])| {
            let mut c = commit(id, 1);
            c.parents = parents.iter().map(|p| (*p).to_string()).collect();
            c
        };
        edges.iter().map(node).collect()
    }

    fn sorted(set: HashSet<String>) -> Vec<String> {
        let mut list: Vec<_> = set.into_iter().collect();
        list.sort();
        list
    }

    #[test]
    fn only_what_the_upstream_lacks_is_pending() {
        // d 合并了 x；上游停在 b，另有自己的 u
        let g = graph(&[
            ("d", &["c", "x"]),
            ("u", &["b"]),
            ("c", &["b"]),
            ("x", &["a"]),
            ("b", &["a"]),
            ("a", &[]),
        ]);
        assert_eq!(sorted(not_in(&g, "d", "u")), ["c", "d", "x"]);
        assert!(not_in(&g, "b", "d").is_empty(), "只是落后");
        assert!(not_in(&g, "d", "d").is_empty());
        assert!(not_in(&g, "d", "没读进来").is_empty());
    }
}
