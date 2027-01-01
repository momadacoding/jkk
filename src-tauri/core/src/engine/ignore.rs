//! 一个路径是不是被 git 忽略了。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 按 git 的规则判断 `rel`（相对工作区根）是不是被忽略了。只看规则，不看它有没有被跟踪。
///
/// 不能直接用 `Repository::is_path_ignored`：libgit2（1.9.6 `git_ignore_path_is_ignored`）从最深一级往上查，
/// 哪一级先命中规则就用哪一级的结论。exclude 是 `!/A/**/` 加 `/A/B-*/` 时，`A/B-1/log` 命中 `!` 那条就算
/// 「没忽略」，查不到上层的 `A/B-1`。git 是父目录被忽略之后，里面的内容不能再放回来。所以从上往下逐级问，
/// 有一级被忽略就算忽略；上层都没被忽略时，libgit2 对这一级的结论与 git 一致。
///
/// 父目录带着末尾的 `/` 问：不带时 libgit2 去磁盘上看它是不是目录，已经删掉的目录就匹配不上
/// `/A/B-*/` 这种只认目录的规则。
pub fn is_ignored(repo: &git2::Repository, rel: &Path) -> Result<bool, git2::Error> {
    // 工作区根自己：git 从不忽略它，而 libgit2 会让 `*` 命中空路径
    if rel.as_os_str().is_empty() {
        return Ok(false);
    }
    Ok(has_ignored_parent(repo, rel, &mut HashMap::new())? || repo.is_path_ignored(rel)?)
}

/// `rel` 的上级目录里有没有被忽略的。`seen` 记住问过的目录，同一批里查很多文件时每个目录只问一次。
pub fn has_ignored_parent(
    repo: &git2::Repository,
    rel: &Path,
    seen: &mut HashMap<PathBuf, bool>,
) -> Result<bool, git2::Error> {
    let mut parents: Vec<&Path> = rel
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    parents.reverse();
    for dir in parents {
        let ignored = match seen.get(dir) {
            Some(known) => *known,
            None => {
                // `join("")` 在末尾补一个分隔符
                let found = repo.is_path_ignored(dir.join(""))?;
                seen.insert(dir.to_path_buf(), found);
                found
            }
        };
        if ignored {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::is_ignored;
    use std::path::Path;
    use std::process::Command;

    /// git 自己的判断，正对照用。`--no-index`：只看规则，不看有没有被跟踪
    fn git_says(root: &Path, rel: &str) -> bool {
        let out = Command::new("git")
            .current_dir(root)
            .args(["check-ignore", "-q", "--no-index", "--", rel])
            .output()
            .unwrap();
        match out.status.code() {
            Some(0) => true,
            Some(1) => false,
            _ => panic!("git check-ignore 失败：{out:?}"),
        }
    }

    fn repo_with_exclude(rules: &str) -> (tempfile::TempDir, git2::Repository) {
        let dir = tempfile::TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join(".git/info")).unwrap();
        std::fs::write(dir.path().join(".git/info/exclude"), rules).unwrap();
        (dir, repo)
    }

    #[test]
    fn an_ignored_parent_wins_over_a_deeper_negation_like_git() {
        let (dir, repo) = repo_with_exclude("!/A/**/\n/A/B-*/\n*.log\n!keep.log\n");
        let root = dir.path();
        std::fs::create_dir_all(root.join("A/B-1/log/debug/case1")).unwrap();
        std::fs::create_dir_all(root.join("A/C/sub")).unwrap();
        for f in [
            "A/B-1/log/debug/case1/1.png",
            "A/B-1/keep.log",
            "A/C/sub/a.txt",
            "A/C/x.log",
            "A/C/keep.log",
        ] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        for (rel, want) in [
            ("A/B-1", true),
            ("A/B-1/log/debug", true),
            ("A/B-1/log/debug/case1/1.png", true),
            ("A/B-1/keep.log", true),
            ("A", false),
            ("A/C/sub", false),
            ("A/C/sub/a.txt", false),
            ("A/C/x.log", true),
            ("A/C/keep.log", false),
        ] {
            assert_eq!(git_says(root, rel), want, "git 对 {rel} 的判断变了");
            assert_eq!(is_ignored(&repo, Path::new(rel)).unwrap(), want, "{rel}");
            // Windows 上监听给的是反斜杠
            if cfg!(windows) {
                let native = rel.replace('/', "\\");
                assert_eq!(is_ignored(&repo, Path::new(&native)).unwrap(), want);
            }
        }
    }

    #[test]
    fn a_nested_gitignore_cannot_bring_back_an_ignored_directory() {
        let (dir, repo) = repo_with_exclude("out/\n");
        let root = dir.path();
        std::fs::create_dir_all(root.join("out/deep")).unwrap();
        std::fs::write(root.join("out/.gitignore"), "!*\n").unwrap();
        std::fs::write(root.join("out/deep/a.txt"), "x").unwrap();
        for rel in ["out/deep", "out/deep/a.txt"] {
            assert!(git_says(root, rel), "git 对 {rel} 的判断变了");
            assert!(is_ignored(&repo, Path::new(rel)).unwrap(), "{rel}");
        }
    }

    #[test]
    fn deleted_paths_follow_their_parents() {
        // 磁盘上什么都没有：删除事件到的时候就是这样
        let (_dir, repo) = repo_with_exclude("!/A/**/\n/A/B-*/\n");
        for (rel, want) in [
            ("A/B-1/log/debug", true),
            ("A/B-1/log/debug/case1/1.png", true),
            ("A/C/sub/a.txt", false),
        ] {
            assert_eq!(is_ignored(&repo, Path::new(rel)).unwrap(), want, "{rel}");
        }
    }

    #[test]
    fn the_worktree_root_itself_is_not_ignored() {
        let (_dir, repo) = repo_with_exclude("*\n");
        assert!(!is_ignored(&repo, Path::new("")).unwrap());
    }
}
