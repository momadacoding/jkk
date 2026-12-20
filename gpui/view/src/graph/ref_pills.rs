//! 提交行上的 ref 标签。移植自 `src/engine/refPills.ts`，测试对应 `tests/vitest/refPills.test.ts`。

use jkk_core::engine::refs::RefPointer;
use std::collections::{HashMap, HashSet};

const PREFIXES: [&str; 3] = ["refs/heads/", "refs/remotes/", "refs/tags/"];
const REMOTE_PREFIX: &str = "refs/remotes/";

/// 去掉 refs/heads/、refs/remotes/、refs/tags/ 前缀，标签上只留下人看的部分。
pub fn short_ref_name(name: &str) -> &str {
    PREFIXES
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .unwrap_or(name)
}

/// 提交行上的一个标签。
// 不派生 Debug / PartialEq：jkk-core 的 RefPointer 只有 Serialize
pub struct RefPill<'a> {
    /// 列表里的唯一键：标签所代表的 ref 全名。
    pub key: &'a str,
    pub kind: &'a str,
    pub label: &'a str,
    /// 标签代表的 ref。合并出来的标签是**本地分支**：PR 编号与 merged-ahead 判断都要拿本地分支。
    pub r#ref: &'a RefPointer,
    /// 并进这个本地分支标签的远程分支短名（如 `origin/main`）；没有则为空。
    pub remotes: Vec<&'a str>,
    /// 本地分支的上游已被删除时，上游短名（如 `origin/main`）。
    pub gone_upstream: Option<&'a str>,
}

/// 本地分支的上游已被删除（`git branch -vv` 里的 `gone`）时给出上游短名。
///
/// 只认本地分支：后端只给本地分支算这个字段，别的 kind 带着值也是脏数据。
pub fn gone_upstream_name(r: &RefPointer) -> Option<&str> {
    if r.kind != "branch" {
        return None;
    }
    r.gone_upstream
        .as_deref()
        .filter(|u| !u.is_empty())
        .map(short_ref_name)
}

/// gone 标记的悬停提示。用户多半是在 `git branch -vv` 里见过这个词才来找的。
pub fn gone_upstream_tooltip(upstream: &str) -> String {
    format!(
        "上游 {upstream} 已不存在（git branch -vv 显示为 gone）\n\
         通常是远端分支已被删除（例如 PR 合并后自动删分支），本地 fetch 时又 prune 掉了。"
    )
}

/// 远程分支短名里去掉 remote 名之后的分支名；拆不出来返回 None。
///
/// 按**第一个** `/` 拆：remote 名本身带斜杠（合法但罕见）时会拆错，后果只是一个远程标签被并进
/// 同名本地分支、或该并的没并——两个 ref 本来就在同一个提交上，合并与否都不会误导「分支在哪」。
fn remote_branch_name(r: &RefPointer) -> Option<&str> {
    if r.kind != "remote" {
        return None;
    }
    let short = r.name.strip_prefix(REMOTE_PREFIX)?;
    let slash = short.find('/')?;
    if slash == 0 || slash == short.len() - 1 {
        return None;
    }
    Some(&short[slash + 1..])
}

/// 把一行上的 refs 变成标签列表：本地分支与**同一行上**的同名远程分支合成一个标签。
///
/// 同一行即同一个提交；两边分叉时它们落在不同的行上，照旧各画各的，分叉这件事不会被藏掉。
/// 顺序沿用输入顺序，被并掉的远程分支从原位置移除。
pub fn build_ref_pills<'a, I>(refs: I) -> Vec<RefPill<'a>>
where
    I: IntoIterator<Item = &'a RefPointer>,
    I::IntoIter: Clone,
{
    let refs = refs.into_iter();
    let local_names: HashSet<&str> = refs
        .clone()
        .filter(|r| r.kind == "branch")
        .map(|r| short_ref_name(&r.name))
        .collect();

    // 本地分支短名 → 并进来的远程分支短名
    let mut merged: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut absorbed: HashSet<&str> = HashSet::new();
    for r in refs.clone() {
        let Some(branch) = remote_branch_name(r) else {
            continue;
        };
        if !local_names.contains(branch) {
            continue;
        }
        merged
            .entry(branch)
            .or_default()
            .push(short_ref_name(&r.name));
        absorbed.insert(r.name.as_str());
    }

    refs.filter(|r| !absorbed.contains(r.name.as_str()))
        .map(|r| {
            let label = short_ref_name(&r.name);
            RefPill {
                key: &r.name,
                kind: &r.kind,
                label,
                r#ref: r,
                remotes: if r.kind == "branch" {
                    merged.get(label).cloned().unwrap_or_default()
                } else {
                    Vec::new()
                },
                gone_upstream: gone_upstream_name(r),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::test_support::r;

    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn local(name: &str) -> RefPointer {
        r(&format!("refs/heads/{name}"), HASH, "branch")
    }
    fn remote(name: &str) -> RefPointer {
        r(&format!("refs/remotes/{name}"), HASH, "remote")
    }
    fn tag(name: &str) -> RefPointer {
        r(&format!("refs/tags/{name}"), HASH, "tag")
    }
    fn labels<'a>(pills: &[RefPill<'a>]) -> Vec<&'a str> {
        pills.iter().map(|p| p.label).collect()
    }

    // ---- shortRefName ----

    #[test]
    fn strips_the_three_prefixes() {
        assert_eq!(short_ref_name("refs/heads/feat/x"), "feat/x");
        assert_eq!(
            short_ref_name("refs/remotes/origin/feat/x"),
            "origin/feat/x"
        );
        assert_eq!(short_ref_name("refs/tags/v1.0"), "v1.0");
    }

    #[test]
    fn strips_only_the_leading_prefix() {
        assert_eq!(short_ref_name("refs/heads/refs/heads/x"), "refs/heads/x");
    }

    // ---- buildRefPills ----

    #[test]
    fn empty_input_gives_empty_list() {
        assert!(build_ref_pills(&[]).is_empty());
    }

    #[test]
    fn local_and_same_name_remote_on_same_row_merge_into_one_pill() {
        let refs = [local("worktree-fix-x"), remote("origin/worktree-fix-x")];
        let pills = build_ref_pills(&refs);
        assert_eq!(pills.len(), 1);
        assert_eq!(pills[0].kind, "branch");
        assert_eq!(pills[0].label, "worktree-fix-x");
        assert_eq!(pills[0].remotes, ["origin/worktree-fix-x"]);
        // PR 查找和 merged-ahead 判断仍然拿本地分支
        assert_eq!(pills[0].r#ref.name, "refs/heads/worktree-fix-x");
    }

    #[test]
    fn remote_listed_before_local_still_merges_and_position_follows_local() {
        let refs = [remote("origin/main"), tag("v1"), local("main")];
        let pills = build_ref_pills(&refs);
        assert_eq!(labels(&pills), ["v1", "main"]);
        assert_eq!(pills[1].remotes, ["origin/main"]);
    }

    #[test]
    fn same_branch_on_several_remotes_all_merge() {
        let refs = [
            local("main"),
            remote("origin/main"),
            remote("upstream/main"),
        ];
        let pills = build_ref_pills(&refs);
        assert_eq!(pills.len(), 1);
        assert_eq!(pills[0].remotes, ["origin/main", "upstream/main"]);
    }

    #[test]
    fn branch_names_with_slashes_match_by_full_name() {
        let refs = [local("feat/x"), remote("origin/feat/x")];
        let pills = build_ref_pills(&refs);
        assert_eq!(pills.len(), 1);
        assert_eq!(pills[0].remotes, ["origin/feat/x"]);
    }

    #[test]
    fn same_suffix_only_does_not_merge() {
        // origin/feat/x 对应的分支是 feat/x，不是 x
        let refs = [local("x"), remote("origin/feat/x")];
        let pills = build_ref_pills(&refs);
        assert_eq!(labels(&pills), ["x", "origin/feat/x"]);
        assert!(pills[0].remotes.is_empty());
    }

    #[test]
    fn remote_without_same_name_local_shows_alone() {
        let refs = [local("main"), remote("origin/other")];
        let pills = build_ref_pills(&refs);
        let kinds: Vec<(&str, &str)> = pills.iter().map(|p| (p.kind, p.label)).collect();
        assert_eq!(kinds, [("branch", "main"), ("remote", "origin/other")]);
    }

    #[test]
    fn different_case_is_not_the_same_name() {
        // git ref 区分大小写
        let refs = [local("Main"), remote("origin/main")];
        assert_eq!(build_ref_pills(&refs).len(), 2);
    }

    #[test]
    fn same_name_tag_is_not_merged_as_remote() {
        let refs = [local("v1"), tag("origin/v1")];
        let pills = build_ref_pills(&refs);
        assert_eq!(pills.len(), 2);
        assert!(pills[0].remotes.is_empty());
    }

    #[test]
    fn remote_ref_without_slash_neither_merges_nor_disappears() {
        let refs = [local("main"), remote("main")];
        assert_eq!(build_ref_pills(&refs).len(), 2);
    }

    #[test]
    fn keys_are_unique_and_equal_full_ref_name() {
        let refs = [local("a"), remote("origin/a"), local("b"), tag("b")];
        let keys: Vec<&str> = build_ref_pills(&refs).iter().map(|p| p.key).collect();
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len());
        assert_eq!(keys, ["refs/heads/a", "refs/heads/b", "refs/tags/b"]);
    }

    // ---- goneUpstreamName ----

    // 形态取自后端对 `git branch -vv` 显示 `[origin/x: gone]` 的分支给出的字段
    fn gone_local(name: &str, upstream: &str) -> RefPointer {
        let mut p = local(name);
        p.gone_upstream = Some(upstream.to_string());
        p
    }

    #[test]
    fn gone_upstream_gives_short_name() {
        let p = gone_local("worktree-kickoff", "refs/remotes/origin/worktree-kickoff");
        assert_eq!(gone_upstream_name(&p), Some("origin/worktree-kickoff"));
    }

    #[test]
    fn gone_local_upstream_strips_refs_heads() {
        assert_eq!(
            gone_upstream_name(&gone_local("child", "refs/heads/base")),
            Some("base")
        );
    }

    #[test]
    fn not_gone_gives_none() {
        assert_eq!(gone_upstream_name(&local("main")), None);
    }

    #[test]
    fn non_local_branch_with_field_is_ignored() {
        let mut p = remote("origin/x");
        p.gone_upstream = Some("refs/remotes/origin/y".into());
        assert_eq!(gone_upstream_name(&p), None);
    }

    // TS 版「旧后端没发这个字段（undefined）」在 Rust 里就是 None，由 not_gone_gives_none 覆盖

    #[test]
    fn empty_string_is_not_an_upstream_name() {
        assert_eq!(gone_upstream_name(&gone_local("main", "")), None);
    }

    // ---- goneUpstreamTooltip ----

    #[test]
    fn tooltip_names_the_upstream_and_says_gone() {
        let text = gone_upstream_tooltip("origin/feature");
        assert!(text.contains("origin/feature"));
        assert!(text.contains("gone"));
    }

    // ---- buildRefPills 与 gone 上游 ----

    #[test]
    fn local_pill_carries_gone_upstream_short_name() {
        let refs = [gone_local("feature", "refs/remotes/origin/feature")];
        let pills = build_ref_pills(&refs);
        assert_eq!(pills[0].gone_upstream, Some("origin/feature"));
        assert!(pills[0].remotes.is_empty());
    }

    #[test]
    fn other_pills_have_no_gone_upstream() {
        let refs = [local("main"), remote("origin/other"), tag("v1")];
        let gone: Vec<Option<&str>> = build_ref_pills(&refs)
            .iter()
            .map(|p| p.gone_upstream)
            .collect();
        assert_eq!(gone, [None, None, None]);
    }
}
