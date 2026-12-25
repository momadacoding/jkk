//! 分支与检出它的 worktree 互相对应。移植自 `src/engine/sidebarLink.ts`，
//! 测试对应 `tests/vitest/sidebarLink.test.ts`。

use jkk_core::engine::refs::RefPointer;
use jkk_core::engine::worktree::Worktree;

/// `read_worktrees` 给游离 HEAD 的 worktree 填的分支名。
const DETACHED: &str = "detached";

fn is_local_branch(r: &RefPointer, name: &str) -> bool {
    r.kind == "branch" && r.name.strip_prefix("refs/heads/") == Some(name)
}

/// 检出着这条本地分支的 worktree。
pub fn worktree_of_branch<'a>(
    worktrees: &'a [Worktree],
    branch: &RefPointer,
) -> Option<&'a Worktree> {
    if branch.kind != "branch" {
        return None;
    }
    let name = branch.name.strip_prefix("refs/heads/")?;
    worktrees
        .iter()
        // 真有一个叫 detached 的分支时，名字分不出是它还是游离 HEAD，再看提交
        .find(|w| w.branch == name && (name != DETACHED || w.head == branch.hash))
}

/// 这个 worktree 检出着的本地分支。游离 HEAD、分支刚被删时为 None。
pub fn branch_of_worktree<'a>(
    refs: &'a [RefPointer],
    worktree: &Worktree,
) -> Option<&'a RefPointer> {
    refs.iter().find(|r| {
        is_local_branch(r, &worktree.branch)
            && (worktree.branch != DETACHED || r.hash == worktree.head)
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use jkk_core::engine::graph::CommitNode;

    pub fn pointer(name: &str, hash: &str, kind: &str) -> RefPointer {
        RefPointer {
            name: name.to_string(),
            hash: hash.to_string(),
            kind: kind.to_string(),
            ahead: None,
            behind: None,
            gone_upstream: None,
            made_here: Vec::new(),
        }
    }

    pub fn commit(id: &str, time: i64) -> CommitNode {
        CommitNode {
            id: id.to_string(),
            parents: Vec::new(),
            author: "alice".to_string(),
            time,
            author_time: None,
            message: id.to_string(),
            baseline_rev: None,
            baseline_floor: None,
            baseline_newer: None,
            baseline_gone: None,
            delivered_rev: None,
            local_only: false,
        }
    }

    pub fn worktree(name: &str, branch: &str, head: &str) -> Worktree {
        Worktree {
            name: name.to_string(),
            path: format!("C:/repo/.worktrees/{name}"),
            head: head.to_string(),
            branch: branch.to_string(),
            is_main: name == "repo",
        }
    }

    fn refs() -> Vec<RefPointer> {
        vec![
            pointer("refs/heads/master", "aaa", "branch"),
            pointer("refs/heads/feat/x", "bbb", "branch"),
            pointer("refs/heads/lonely", "ccc", "branch"),
            pointer("refs/remotes/origin/feat/x", "ddd", "remote"),
        ]
    }

    fn worktrees() -> Vec<Worktree> {
        vec![
            worktree("repo", "master", "aaa"),
            worktree("wt-x", "feat/x", "bbb"),
            worktree("wt-detached", "detached", "eee"),
        ]
    }

    fn found(worktrees: &[Worktree], r: &RefPointer) -> Option<String> {
        worktree_of_branch(worktrees, r).map(|w| w.path.clone())
    }

    #[test]
    fn a_branch_finds_the_worktree_that_has_it_checked_out() {
        let (refs, wts) = (refs(), worktrees());
        let path = |name: &str| Some(format!("C:/repo/.worktrees/{name}"));
        assert_eq!(found(&wts, &refs[0]), path("repo"));
        assert_eq!(found(&wts, &refs[1]), path("wt-x"));
        assert_eq!(found(&wts, &refs[2]), None);
        // origin/feat/x 不是本地分支
        assert_eq!(found(&wts, &refs[3]), None);
        assert_eq!(found(&[], &refs[0]), None);
        // worktree 列表比 refs 旧，仍按名字对上
        let moved = pointer("refs/heads/feat/x", "fff", "branch");
        assert_eq!(found(&wts, &moved), path("wt-x"));
    }

    #[test]
    fn worktrees_with_the_same_folder_name_are_told_apart() {
        let mut same = [
            worktree("app", "master", "aaa"),
            worktree("app", "feat/x", "bbb"),
        ];
        same[1].path = "C:/y/app".to_string();
        assert_eq!(found(&same, &refs()[1]).as_deref(), Some("C:/y/app"));
    }

    #[test]
    fn a_worktree_finds_its_branch() {
        let (mut refs, wts) = (refs(), worktrees());
        let name =
            |refs: &[RefPointer], w: &Worktree| branch_of_worktree(refs, w).map(|r| r.name.clone());
        assert_eq!(name(&refs, &wts[1]).as_deref(), Some("refs/heads/feat/x"));
        assert_eq!(name(&refs, &wts[2]), None);
        assert_eq!(name(&refs, &worktree("gone", "gone", "123")), None);
        assert_eq!(name(&refs, &worktree("empty", "", "123")), None);
        // 真有一个叫 detached 的分支
        refs.push(pointer("refs/heads/detached", "999", "branch"));
        assert_eq!(name(&refs, &wts[2]), None);
        assert_eq!(found(&wts, &refs[4]), None);
        refs[4].hash = "eee".to_string();
        assert_eq!(name(&refs, &wts[2]).as_deref(), Some("refs/heads/detached"));
    }
}
