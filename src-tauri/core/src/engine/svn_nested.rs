//! 白名单里的嵌套 git 仓库（spec 2026-12-11-svn-nested-git-design）。
//!
//! git 遍历工作区时，遇到「索引里没有它下面的条目、里面又有 `.git`（目录或文件）」的目录，
//! 不进去收文件，只在目录的位置记一条子模块指针（mode 160000）；嵌套仓库一个提交都没有时
//! `git add -A` 直接失败（`'X/' does not have a commit checked out`，git 2.51 实测）。
//! 录基线、更新 / 交付预检、手动体检都在临时索引上 `git add -A` / `git ls-files -o`，都会撞上。
//!
//! 这里从已有的 `svn status --no-ignore -v` 结果认出两类目录，交给 [`TempIndex`] 处理：
//!
//! | 类别 | 判据 | 处理 |
//! |---|---|---|
//! | SVN 不管的目录 | `?` / `I`、磁盘上是目录、名字不是 `.git` | `git add` 时整个排除（修法 A′） |
//! | SVN 管的嵌套仓库 | 名字是 `.git` 的 `?` / `I` 条目的父目录 | 起步前放一条占位条目（修法 B） |
//!
//! 不另外遍历磁盘：SVN 管的目录里的 `.git` 在 `svn status` 里列成 `?`（svn 1.14 实测）；SVN 不管的
//! 目录里的 `.git` 不会单列（svn 不进 `?` 目录），归第一类。
//!
//! [`TempIndex`]: crate::engine::svn_baseline::TempIndex

use crate::engine::svn_gitignore::{query_verdicts, GitCtx};
use crate::engine::svn_xml::StatusEntry;
use crate::error::Result;
use std::collections::BTreeSet;
use std::path::Path;

/// 占位条目的文件名。放在每个 SVN 管的嵌套仓库下，磁盘上不存在，`git add -A` 会把它当删除摘掉。
pub(crate) const SEED_NAME: &str = ".jkk-nested-seed";

/// 一次录制 / 预检要特殊处理的目录，路径都是仓库内相对路径、正斜杠、无尾斜杠。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NestedGit {
    /// SVN 不管（`?` / `I`）的目录。里面的文件录完本来就全部剔除，所以 `git add` 时整个排除，
    /// 结果不变；里面有嵌套仓库或 worktree 时也就不会被记成指针。
    unmanaged: Vec<String>,
    /// SVN 管、自己里面又有 `.git` 的目录。
    managed: Vec<String>,
}

impl NestedGit {
    /// 从 [`crate::engine::svn_dirty::read_dirty`] 的结果认出两类目录。
    ///
    /// 只看 `item`：`unversioned` / `ignored` 之外的状态（`added` 的目录等）原样交给 git，与改动前相同。
    pub fn from_dirty(repo_root: &str, dirty: &[StatusEntry]) -> Self {
        let root = Path::new(repo_root);
        let mut unmanaged = BTreeSet::new();
        let mut managed = BTreeSet::new();
        for e in dirty {
            if !matches!(e.item.as_str(), "unversioned" | "ignored") {
                continue;
            }
            let path = e.path.replace('\\', "/");
            let path = path.trim_end_matches('/');
            let (parent, name) = match path.rsplit_once('/') {
                Some((p, n)) => (p, n),
                None => ("", path),
            };
            if name.eq_ignore_ascii_case(".git") {
                // 仓库根自己的 `.git` 是我们的仓库（白名单是整个仓库时会列出来）
                if !parent.is_empty() {
                    managed.insert(parent.to_string());
                }
            } else if root.join(path).is_dir() {
                unmanaged.insert(path.to_string());
            }
        }
        // 父目录本身在 SVN 不管的目录里时，它会被整个排除，用不着占位（svn 不进 `?` 目录，正常走不到）
        managed.retain(|m| !unmanaged.iter().any(|u| is_at_or_under(m, u)));
        Self {
            unmanaged: unmanaged.into_iter().collect(),
            managed: managed.into_iter().collect(),
        }
    }

    /// 两类都没有：调用方照原来的命令走。
    pub fn is_empty(&self) -> bool {
        self.unmanaged.is_empty() && self.managed.is_empty()
    }

    pub fn unmanaged(&self) -> &[String] {
        &self.unmanaged
    }

    pub fn managed(&self) -> &[String] {
        &self.managed
    }

    /// `git add` 用的排除 pathspec。`literal`：目录名里的 `*`、`[` 不当通配符。
    ///
    /// **git 自己忽略的目录不排除**：排除一个被 `.gitignore` 忽略的目录时，`git add` 会把它当成
    /// 「点名要加的忽略路径」报 `The following paths are ignored…` 并以 1 退出（git 2.51 实测，
    /// 命令行与 `--pathspec-from-file` 相同）。git 本来就不进被忽略的目录（含祖先被忽略的），
    /// 不排除它们结果不变。裁决由 `check-ignore` 给（祖先被忽略时它同样报忽略，实测）；查不到
    /// 裁决的按没被忽略处理，照常排除。
    pub(crate) fn exclude_pathspecs(&self, repo_root: &str) -> Result<Vec<String>> {
        if self.unmanaged.is_empty() {
            return Ok(Vec::new());
        }
        let dirs: Vec<&str> = self.unmanaged.iter().map(String::as_str).collect();
        let verdicts = query_verdicts(&GitCtx::Repo(repo_root), &dirs)?;
        Ok(self
            .unmanaged
            .iter()
            .filter(|d| !verdicts.get(*d).is_some_and(|v| v.ignores()))
            .map(|d| format!(":(exclude,literal){d}"))
            .collect())
    }

    /// 每个 SVN 管的嵌套仓库一条占位路径，保证磁盘上不存在（存在就换个后缀）。
    pub(crate) fn seed_paths(&self, repo_root: &str) -> Vec<String> {
        let root = Path::new(repo_root);
        self.managed
            .iter()
            .map(|d| {
                let mut n = 0u32;
                loop {
                    let p = match n {
                        0 => format!("{d}/{SEED_NAME}"),
                        _ => format!("{d}/{SEED_NAME}-{n}"),
                    };
                    if root.join(&p).symlink_metadata().is_err() {
                        break p;
                    }
                    n += 1;
                }
            })
            .collect()
    }

    /// 去掉落在 SVN 不管的目录里（含目录本身）的路径。`git ls-files` 没有 `--pathspec-from-file`，
    /// 预检在输出上滤。
    pub(crate) fn drop_unmanaged(&self, set: &mut BTreeSet<String>) {
        if self.unmanaged.is_empty() {
            return;
        }
        set.retain(|p| !self.is_unmanaged(p));
    }

    /// `path` 是某个 SVN 不管的目录本身或在它下面。
    pub fn is_unmanaged(&self, path: &str) -> bool {
        self.unmanaged.iter().any(|u| is_at_or_under(path, u))
    }
}

/// `path` 是 `dir` 本身或在它下面。大小写按字面比：两边都来自同一次 `svn status` 与 git 输出，
/// 写法与磁盘一致。
fn is_at_or_under(path: &str, dir: &str) -> bool {
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, item: &str) -> StatusEntry {
        StatusEntry {
            path: path.to_string(),
            item: item.to_string(),
            props: "none".to_string(),
            wc_locked: false,
            revision: None,
            copied: false,
            schedule: None,
        }
    }

    #[test]
    fn the_two_kinds_are_told_apart_and_the_root_git_is_not_nested() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Code/Wt")).unwrap();
        std::fs::create_dir_all(root.join("Code/Nested/.git")).unwrap();
        std::fs::write(root.join("Code/U.cs"), "u").unwrap();
        let dirty = vec![
            entry(".git", "unversioned"),
            entry("Code\\Nested\\.git", "unversioned"),
            entry("Code/Wt", "ignored"),
            entry("Code/U.cs", "unversioned"),
            entry("Code/Gone", "unversioned"), // 磁盘上已经没有
            entry("Code/Added", "added"),
        ];
        let n = NestedGit::from_dirty(&root.to_string_lossy(), &dirty);
        assert_eq!(n.unmanaged(), ["Code/Wt"]);
        assert_eq!(n.managed(), ["Code/Nested"]);
    }

    #[test]
    fn a_directory_git_already_ignores_is_not_excluded() {
        // 排除被 `.gitignore` 忽略的目录会让 `git add` 报「paths are ignored」并失败
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        let r = root.to_string_lossy().to_string();
        crate::engine::git_cli::run_git(&r, &["init", "-q"]).unwrap();
        std::fs::create_dir_all(root.join("Code/obj/Debug")).unwrap();
        std::fs::create_dir_all(root.join("Code/Wt")).unwrap();
        std::fs::write(root.join("Code/.gitignore"), "obj/\n").unwrap();
        let n = NestedGit::from_dirty(
            &r,
            &[
                entry("Code/obj", "unversioned"),
                entry("Code/obj/Debug", "unversioned"),
                entry("Code/Wt", "unversioned"),
            ],
        );
        assert_eq!(
            n.exclude_pathspecs(&r).unwrap(),
            [":(exclude,literal)Code/Wt"]
        );
    }

    #[test]
    fn a_seed_name_taken_on_disk_gets_another_suffix() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("N/.git")).unwrap();
        std::fs::write(root.join("N").join(SEED_NAME), "x").unwrap();
        let n = NestedGit::from_dirty(&root.to_string_lossy(), &[entry("N/.git", "unversioned")]);
        assert_eq!(
            n.seed_paths(&root.to_string_lossy()),
            [format!("N/{SEED_NAME}-1")]
        );
    }

    #[test]
    fn only_paths_at_or_under_an_unmanaged_dir_are_dropped() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("Code/Wt")).unwrap();
        let n = NestedGit::from_dirty(
            &dir.path().to_string_lossy(),
            &[entry("Code/Wt", "unversioned")],
        );
        let mut set: BTreeSet<String> = ["Code/Wt", "Code/Wt/A.cs", "Code/Wt2/B.cs", "Code/C.cs"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        n.drop_unmanaged(&mut set);
        assert_eq!(
            set.into_iter().collect::<Vec<_>>(),
            ["Code/C.cs", "Code/Wt2/B.cs"]
        );
    }
}
