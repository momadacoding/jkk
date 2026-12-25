//! tag 的排列。移植自 `src/engine/tagOrder.ts`，测试对应 `tests/vitest/tagOrder.test.ts`。

use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::refs::RefPointer;
use std::cmp::Reverse;
use std::collections::HashMap;

/// 按目标提交的时间从新到旧。目标不在图里的沉到最后；时间相同的按名字倒序，顺序才不会漂。
///
/// 名字按字节比，TS 版是 `localeCompare`：只在同一条提交上有多个 tag 时才看得出差别。
pub fn sort_tags(tags: &mut [&RefPointer], commits: &[CommitNode]) {
    let time_of: HashMap<&str, i64> = commits.iter().map(|c| (c.id.as_str(), c.time)).collect();
    // None 比任何 Some 都小，倒过来就在最后
    tags.sort_by_key(|t| Reverse((time_of.get(t.hash.as_str()).copied(), t.name.as_str())));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::link::tests::{commit, pointer};

    fn sorted(tags: &[(&str, &str)], commits: &[CommitNode]) -> Vec<String> {
        let refs: Vec<_> = tags
            .iter()
            .map(|(name, hash)| pointer(&format!("refs/tags/{name}"), hash, "tag"))
            .collect();
        let mut tags: Vec<_> = refs.iter().collect();
        sort_tags(&mut tags, commits);
        tags.iter()
            .map(|t| t.name.replace("refs/tags/", ""))
            .collect()
    }

    #[test]
    fn newest_target_comes_first() {
        let commits = [commit("c3", 300), commit("c2", 200), commit("c1", 100)];
        assert_eq!(
            sorted(&[("old", "c1"), ("new", "c3"), ("mid", "c2")], &commits),
            ["new", "mid", "old"]
        );
        // 按时间，不按版本号的字面
        assert_eq!(
            sorted(&[("v0.2.0", "c1"), ("v0.10.0", "c2")], &commits),
            ["v0.10.0", "v0.2.0"]
        );
    }

    #[test]
    fn targets_outside_the_graph_sink() {
        let commits = [commit("c1", -5)];
        assert_eq!(
            sorted(&[("dangling", "nope"), ("real", "c1")], &commits),
            ["real", "dangling"]
        );
        assert_eq!(sorted(&[("a", "x"), ("b", "y")], &[]), ["b", "a"]);
    }

    #[test]
    fn ties_are_broken_by_name() {
        let commits = [commit("c1", 100)];
        assert_eq!(
            sorted(&[("alpha", "c1"), ("beta", "c1")], &commits),
            ["beta", "alpha"]
        );
        assert!(sorted(&[], &commits).is_empty());
    }
}
