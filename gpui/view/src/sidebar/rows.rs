//! 侧边栏该画哪些行。
//!
//! 所有分区摊成一个等高的列表，几百个分支时才能只画看得见的那几行。
//! 能力裁剪与基线分支的判断移植自 `src/engine/capabilities.ts`。

use std::collections::HashMap;

use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::path::normalize;
use jkk_core::engine::refs::RefPointer;
use jkk_core::engine::stash::StashEntry;
use jkk_core::engine::svn_config::BASELINE_BRANCH;
use jkk_core::engine::worktree::Worktree;
use jkk_core::vcs::Capabilities;

use super::link::{branch_of_worktree, worktree_of_branch};
use super::stash_label::shorten_stash_message;
use super::tag_order::sort_tags;
use crate::graph::ref_pills::{gone_upstream_name, short_ref_name};

/// 能收起的一段：四个分区，以及分支里的两组。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fold {
    Branches,
    Local,
    Remote,
    Tags,
    Worktrees,
    Stashes,
}

/// 除 refs 以外、侧边栏自己读的东西。
pub struct Info {
    /// 当前分支；游离 HEAD 时为 None
    pub head: Option<String>,
    pub capabilities: Capabilities,
    /// 读不出来时是原因。一个分区读不出来不该连累别的
    pub worktrees: Result<Vec<Worktree>, String>,
    pub stashes: Result<Vec<StashEntry>, String>,
    /// 落后 SVN 基线的本地分支；普通 git 仓库为空
    pub behind_baseline: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// 认行用，也用来记哪一行被点中
    pub key: String,
    pub label: String,
    pub kind: RowKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    /// 分区或分组的标题。`count` 为 None 是没读出来
    Head {
        fold: Fold,
        count: Option<usize>,
        open: bool,
    },
    Branch {
        hash: String,
        current: bool,
        ahead: usize,
        behind: usize,
        /// 上游已被删除时，上游的短名
        gone: Option<String>,
        /// SVN 基线分支
        baseline: bool,
        /// 落后 SVN 基线
        stale: bool,
    },
    Remote {
        hash: String,
    },
    Tag {
        hash: String,
    },
    Worktree {
        path: String,
        head: String,
        branch: String,
        current: bool,
        /// 主工作区，不能删
        main: bool,
    },
    Stash {
        index: usize,
        hash: String,
        /// 没有截短的说明
        message: String,
    },
    /// 分区是空的，说一声
    Empty,
    /// 分区没读出来
    Error,
}

/// 用户点过的才记；没点过的走默认值。
pub type Folds = HashMap<Fold, bool>;

pub fn is_open(folds: &Folds, fold: Fold, stashes: usize) -> bool {
    folds.get(&fold).copied().unwrap_or(match fold {
        Fold::Branches | Fold::Local | Fold::Worktrees => true,
        // 展开就把下面的分区挤出屏幕，平时也不常看
        Fold::Remote | Fold::Tags => false,
        Fold::Stashes => stashes > 0,
    })
}

pub fn worktree_key(path: &str) -> String {
    format!("worktree {}", normalize(path))
}

pub fn stash_key(hash: &str) -> String {
    format!("stash {hash}")
}

/// 普通 git 仓库里叫 `svn/base` 的分支是用户自己的，不标。
/// 精确匹配：`svn/base-backup` 是另一条分支。
fn is_protected_baseline(name: &str, caps: &Capabilities) -> bool {
    caps.vcs == "svn" && name == BASELINE_BRANCH
}

pub fn build(
    info: &Info,
    refs: &[RefPointer],
    commits: &[CommitNode],
    repo: &str,
    folds: &Folds,
) -> Vec<Row> {
    let stashes = info.stashes.as_ref().map_or(0, Vec::len);
    let mut out = Rows {
        rows: Vec::new(),
        folds,
        stashes,
    };
    let of_kind =
        |kind: &str| -> Vec<&RefPointer> { refs.iter().filter(|r| r.kind == kind).collect() };

    let local = of_kind("branch");
    let remote = if info.capabilities.remotes {
        of_kind("remote")
    } else {
        Vec::new()
    };
    if out.head("BRANCHES", Fold::Branches, Some(local.len() + remote.len())) {
        if out.head("Local", Fold::Local, Some(local.len())) {
            out.rows.extend(local.iter().map(|r| branch_row(r, info)));
        }
        if info.capabilities.remotes && out.head("Remote", Fold::Remote, Some(remote.len())) {
            out.rows.extend(remote.iter().map(|r| {
                ref_row(
                    r,
                    RowKind::Remote {
                        hash: r.hash.clone(),
                    },
                )
            }));
        }
    }

    if info.capabilities.tags {
        let mut tags = of_kind("tag");
        if out.head("TAGS", Fold::Tags, Some(tags.len())) {
            sort_tags(&mut tags, commits);
            out.empty_if(tags.is_empty(), "tags", "没有 tag");
            out.rows.extend(tags.iter().map(|r| {
                ref_row(
                    r,
                    RowKind::Tag {
                        hash: r.hash.clone(),
                    },
                )
            }));
        }
    }

    if info.capabilities.worktrees {
        let list = out.read("WORKTREES", Fold::Worktrees, "worktrees", &info.worktrees);
        out.rows.extend(list.iter().map(|w| Row {
            key: worktree_key(&w.path),
            label: w.name.clone(),
            kind: RowKind::Worktree {
                path: w.path.clone(),
                head: w.head.clone(),
                branch: w.branch.clone(),
                current: normalize(&w.path) == normalize(repo),
                main: w.is_main,
            },
        }));
    }

    let list = out.read("STASHES", Fold::Stashes, "stashes", &info.stashes);
    out.empty_if(
        info.stashes.is_ok() && stashes == 0 && out.open(Fold::Stashes),
        "stashes",
        "没有 stash",
    );
    out.rows.extend(list.iter().map(|s| Row {
        key: stash_key(&s.hash),
        label: shorten_stash_message(&s.message).to_string(),
        kind: RowKind::Stash {
            index: s.index,
            hash: s.hash.clone(),
            message: s.message.clone(),
        },
    }));
    out.rows
}

struct Rows<'a> {
    rows: Vec<Row>,
    folds: &'a Folds,
    stashes: usize,
}

impl Rows<'_> {
    fn open(&self, fold: Fold) -> bool {
        is_open(self.folds, fold, self.stashes)
    }

    /// 加一行标题，返回它是不是展开的。
    fn head(&mut self, label: &str, fold: Fold, count: Option<usize>) -> bool {
        let open = self.open(fold);
        self.rows.push(Row {
            key: format!("head {label}"),
            label: label.to_string(),
            kind: RowKind::Head { fold, count, open },
        });
        open
    }

    fn empty_if(&mut self, empty: bool, name: &str, label: &str) {
        if empty {
            self.rows.push(Row {
                key: format!("empty {name}"),
                label: label.to_string(),
                kind: RowKind::Empty,
            });
        }
    }

    /// 可能读不出来的分区：加标题，返回该画的条目。读不出来时原因总是画出来，收起也一样。
    fn read<'a, T>(
        &mut self,
        label: &str,
        fold: Fold,
        name: &str,
        list: &'a Result<Vec<T>, String>,
    ) -> &'a [T] {
        let open = self.head(label, fold, list.as_ref().ok().map(Vec::len));
        match list {
            Ok(list) if open => list,
            Ok(_) => &[],
            Err(e) => {
                self.rows.push(Row {
                    key: format!("error {name}"),
                    label: format!("读取失败：{e}"),
                    kind: RowKind::Error,
                });
                &[]
            }
        }
    }
}

/// 当前分支的 ref。游离 HEAD、还没有提交时没有。
pub fn current_branch<'a>(info: &Info, refs: &'a [RefPointer]) -> Option<&'a RefPointer> {
    let head = info.head.as_deref()?;
    refs.iter()
        .find(|r| r.kind == "branch" && short_ref_name(&r.name) == head)
}

fn ref_row(r: &RefPointer, kind: RowKind) -> Row {
    Row {
        key: r.name.clone(),
        label: short_ref_name(&r.name).to_string(),
        kind,
    }
}

fn branch_row(r: &RefPointer, info: &Info) -> Row {
    let name = short_ref_name(&r.name);
    let kind = RowKind::Branch {
        hash: r.hash.clone(),
        current: info.head.as_deref() == Some(name),
        ahead: r.ahead.unwrap_or(0),
        behind: r.behind.unwrap_or(0),
        gone: gone_upstream_name(r).map(str::to_string),
        baseline: is_protected_baseline(name, &info.capabilities),
        stale: info.behind_baseline.iter().any(|b| b == name),
    };
    ref_row(r, kind)
}

/// 点中一行时要亮起来的行：分支连同检出着它的 worktree，worktree 连同它的分支。
pub fn lit_keys(row: &Row, refs: &[RefPointer], worktrees: &[Worktree]) -> Vec<String> {
    let mut keys = vec![row.key.clone()];
    match &row.kind {
        RowKind::Branch { .. } => {
            let branch = refs.iter().find(|r| r.name == row.key);
            let tree = branch.and_then(|r| worktree_of_branch(worktrees, r));
            keys.extend(tree.map(|w| worktree_key(&w.path)));
        }
        RowKind::Worktree { path, .. } => {
            let tree = worktrees.iter().find(|w| &w.path == path);
            let branch = tree.and_then(|w| branch_of_worktree(refs, w));
            keys.extend(branch.map(|r| r.name.clone()));
        }
        _ => {}
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::link::tests::{commit, pointer, worktree};

    fn svn() -> Capabilities {
        Capabilities {
            vcs: "svn",
            worktrees: false,
            tags: false,
            remotes: false,
            pull_requests: false,
            cherry_pick: false,
            patches: false,
        }
    }

    fn info(capabilities: Capabilities) -> Info {
        Info {
            head: Some("main".to_string()),
            capabilities,
            worktrees: Ok(vec![
                worktree("repo", "main", "c1"),
                worktree("wt-x", "feat/x", "c2"),
            ]),
            stashes: Ok(Vec::new()),
            behind_baseline: Vec::new(),
        }
    }

    fn stash(index: usize) -> StashEntry {
        StashEntry {
            index,
            message: "WIP on main: da964eb 改到一半".to_string(),
            hash: format!("s{index}"),
            author: "alice".to_string(),
            time: 1,
            parents: vec!["c1".to_string()],
        }
    }

    fn refs() -> Vec<RefPointer> {
        let mut x = pointer("refs/heads/feat/x", "c2", "branch");
        (x.ahead, x.behind) = (Some(2), Some(0));
        let mut old = pointer("refs/heads/old", "c1", "branch");
        old.gone_upstream = Some("refs/remotes/origin/old".to_string());
        vec![
            pointer("HEAD", "c1", "head"),
            pointer("refs/heads/main", "c1", "branch"),
            x,
            old,
            pointer("refs/heads/svn/base", "c1", "branch"),
            pointer("refs/heads/svn/base-backup", "c1", "branch"),
            pointer("refs/remotes/origin/main", "c1", "remote"),
            pointer("refs/tags/v1", "c1", "tag"),
            pointer("refs/tags/v2", "c2", "tag"),
        ]
    }

    const REPO: &str = "c:\\Repo\\.worktrees\\repo\\";

    fn rows(info: &Info, folds: &Folds) -> Vec<Row> {
        let commits = [commit("c2", 2), commit("c1", 1)];
        build(info, &refs(), &commits, REPO, folds)
    }

    fn labels(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.label.as_str()).collect()
    }

    #[test]
    fn long_and_rarely_used_parts_start_folded() {
        let mut i = info(Capabilities::all());
        assert_eq!(
            labels(&rows(&i, &Folds::new())),
            [
                "BRANCHES",
                "Local",
                "main",
                "feat/x",
                "old",
                "svn/base",
                "svn/base-backup",
                "Remote",
                "TAGS",
                "WORKTREES",
                "repo",
                "wt-x",
                "STASHES",
            ]
        );
        // 有 stash 时才默认展开
        i.stashes = Ok(vec![stash(0)]);
        assert_eq!(labels(&rows(&i, &Folds::new())).last(), Some(&"改到一半"));
        // 用户收起过就不再自己展开
        let folded = Folds::from([(Fold::Stashes, false), (Fold::Branches, false)]);
        assert_eq!(
            labels(&rows(&i, &folded)),
            ["BRANCHES", "TAGS", "WORKTREES", "repo", "wt-x", "STASHES"]
        );
    }

    #[test]
    fn opened_parts_list_their_items_or_say_they_are_empty() {
        let i = info(Capabilities::all());
        let open = Folds::from([
            (Fold::Branches, false),
            (Fold::Tags, true),
            (Fold::Worktrees, false),
            (Fold::Stashes, true),
        ]);
        assert_eq!(
            labels(&rows(&i, &open)),
            [
                "BRANCHES",
                "TAGS",
                "v2",
                "v1",
                "WORKTREES",
                "STASHES",
                "没有 stash"
            ]
        );
        let none = build(&i, &[], &[], REPO, &open);
        assert_eq!(
            labels(&none),
            [
                "BRANCHES",
                "TAGS",
                "没有 tag",
                "WORKTREES",
                "STASHES",
                "没有 stash"
            ]
        );
    }

    #[test]
    fn a_part_that_cannot_be_read_says_why_and_leaves_the_rest_alone() {
        let mut i = info(Capabilities::all());
        i.worktrees = Err("坏了".to_string());
        let rows = rows(&i, &Folds::from([(Fold::Worktrees, false)]));
        let at = rows
            .iter()
            .position(|r| r.kind == RowKind::Error)
            .unwrap_or(0);
        assert_eq!(rows[at].label, "读取失败：坏了");
        assert!(matches!(
            rows[at - 1].kind,
            RowKind::Head {
                count: None,
                fold: Fold::Worktrees,
                ..
            }
        ));
        assert!(labels(&rows).contains(&"main"));
    }

    #[test]
    fn an_svn_repo_has_no_git_only_parts_and_marks_its_baseline() {
        let mut i = info(svn());
        i.behind_baseline = vec!["old".to_string()];
        let rows = rows(&i, &Folds::from([(Fold::Remote, true), (Fold::Tags, true)]));
        assert_eq!(
            labels(&rows),
            [
                "BRANCHES",
                "Local",
                "main",
                "feat/x",
                "old",
                "svn/base",
                "svn/base-backup",
                "STASHES",
            ]
        );
        // 总数里不算没显示的远程分支
        assert!(matches!(rows[0].kind, RowKind::Head { count: Some(5), .. }));
        let marked = |want: fn(&RowKind) -> bool| -> Vec<&str> {
            let hit = rows.iter().filter(|r| want(&r.kind));
            hit.map(|r| r.label.as_str()).collect()
        };
        assert_eq!(
            marked(|k| matches!(k, RowKind::Branch { baseline: true, .. })),
            ["svn/base"]
        );
        assert_eq!(
            marked(|k| matches!(k, RowKind::Branch { stale: true, .. })),
            ["old"]
        );
    }

    #[test]
    fn branch_rows_carry_their_state() {
        let mut i = info(Capabilities::all());
        let list = rows(&i, &Folds::new());
        let branch = |name: &str| {
            list.iter()
                .find(|r| r.label == name)
                .map(|r| r.kind.clone())
        };
        assert!(matches!(
            branch("main"),
            Some(RowKind::Branch { current: true, .. })
        ));
        assert!(matches!(
            branch("feat/x"),
            Some(RowKind::Branch {
                current: false,
                ahead: 2,
                behind: 0,
                ..
            })
        ));
        assert!(matches!(
            branch("old"),
            Some(RowKind::Branch { gone: Some(up), .. }) if up == "origin/old"
        ));
        // 普通 git 仓库里的 svn/base 是用户自己的分支
        assert!(matches!(
            branch("svn/base"),
            Some(RowKind::Branch {
                baseline: false,
                ..
            })
        ));
        // 游离 HEAD：哪条都不是当前
        i.head = None;
        let detached = rows(&i, &Folds::new());
        assert!(!detached
            .iter()
            .any(|r| matches!(r.kind, RowKind::Branch { current: true, .. })));
    }

    #[cfg(windows)]
    #[test]
    fn the_open_worktree_is_found_however_its_path_is_written() {
        let list = rows(&info(Capabilities::all()), &Folds::new());
        let current: Vec<_> = list
            .iter()
            .filter(|r| matches!(r.kind, RowKind::Worktree { current: true, .. }))
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(current, ["repo"]);
    }

    #[test]
    fn a_branch_and_its_worktree_light_up_together() {
        let i = info(Capabilities::all());
        let list = rows(&i, &Folds::from([(Fold::Tags, true)]));
        let trees = i.worktrees.as_deref().unwrap_or(&[]);
        let lit = |label: &str| {
            let row = list.iter().find(|r| r.label == label);
            row.map(|r| lit_keys(r, &refs(), trees)).unwrap_or_default()
        };
        let tree = worktree_key("C:/repo/.worktrees/wt-x");
        assert_eq!(lit("feat/x"), ["refs/heads/feat/x", tree.as_str()]);
        assert_eq!(lit("wt-x"), [tree.as_str(), "refs/heads/feat/x"]);
        assert_eq!(lit("old"), ["refs/heads/old"]);
        assert_eq!(lit("v1"), ["refs/tags/v1"]);
    }
}
