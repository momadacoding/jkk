//! 改动文件的目录树。移植自 `src/engine/fileTree.ts`，测试对应 `tests/vitest/fileTree.test.ts`。
//!
//! `treeFilePaths` / `collectDirPaths` 只有「本地改动」用得到，没有移植。

use std::cmp::Ordering;
use std::collections::HashMap;

/// 建树的输入：一条扁平路径 + 它的状态（`FileDiff::status` 的取值）。
#[derive(Debug, Clone, Copy)]
pub struct TreeEntry<'a> {
    pub path: &'a str,
    /// None = 没有变更（浏览整棵树时的普通文件），不画状态角标
    pub status: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeNode {
    File {
        name: String,
        /// 完整路径，同时用作选中标识
        path: String,
        status: Option<String>,
    },
    Dir {
        name: String,
        /// 从根算起的目录路径，用作展开状态的 key
        path: String,
        children: Vec<TreeNode>,
    },
}

impl TreeNode {
    pub fn name(&self) -> &str {
        match self {
            TreeNode::File { name, .. } | TreeNode::Dir { name, .. } => name,
        }
    }
}

/// 建树时的一层：按名字查子目录和文件，避免每加一个文件都把同级扫一遍。
#[derive(Default)]
struct Level {
    dirs: HashMap<String, Level>,
    files: HashMap<String, FileEntry>,
}

struct FileEntry {
    /// 树里显示、也用来选中的路径
    path: String,
    status: Option<String>,
}

/// 把扁平路径列表建成目录树。
///
/// 不做「单子目录折叠」，与 Tauri 版一致。同一路径出现多次时以最后一条为准。
pub fn build_file_tree<'a>(entries: impl IntoIterator<Item = TreeEntry<'a>>) -> Vec<TreeNode> {
    let mut root = Level::default();
    for entry in entries {
        // git 给的是正斜杠，但工作区路径在 Windows 上可能混进反斜杠
        let segments: Vec<&str> = entry
            .path
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .collect();
        let Some((name, dirs)) = segments.split_last() else {
            continue;
        };
        let mut level = &mut root;
        for dir in dirs {
            level = level.dirs.entry(dir.to_string()).or_default();
        }
        level.files.insert(
            name.to_string(),
            FileEntry {
                path: segments.join("/"),
                status: entry.status.map(str::to_string),
            },
        );
    }
    into_nodes(root, "").0
}

/// 转成排好序的节点，并返回这一层里有没有冲突文件。
///
/// 冲突文件、含冲突的目录排在同层最前面；其余目录在前、文件在后，同类按名字排。
fn into_nodes(level: Level, prefix: &str) -> (Vec<TreeNode>, bool) {
    let mut ranked: Vec<(bool, TreeNode)> =
        Vec::with_capacity(level.dirs.len() + level.files.len());
    for (name, child) in level.dirs {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let (children, conflict) = into_nodes(child, &path);
        ranked.push((
            conflict,
            TreeNode::Dir {
                name,
                path,
                children,
            },
        ));
    }
    for (name, file) in level.files {
        let conflict = file.status.as_deref() == Some("conflicted");
        ranked.push((
            conflict,
            TreeNode::File {
                name,
                path: file.path,
                status: file.status,
            },
        ));
    }
    let is_file = |n: &TreeNode| matches!(n, TreeNode::File { .. });
    ranked.sort_by(|(ca, a), (cb, b)| {
        cb.cmp(ca)
            .then_with(|| is_file(a).cmp(&is_file(b)))
            .then_with(|| compare_names(a.name(), b.name()))
    });
    let conflict = ranked.first().is_some_and(|(c, _)| *c);
    (ranked.into_iter().map(|(_, n)| n).collect(), conflict)
}

/// 这个文件的各级上级目录，从外到里。
pub fn open_ancestors(path: &str) -> impl Iterator<Item = String> + '_ {
    path.match_indices('/')
        .map(|(at, _)| path[..at].to_string())
}

/// ASCII 标点在 ICU 默认排序里的次序，都排在数字和字母前面。
const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// 近似 TS 的 `localeCompare`：标点 < 数字 < 字母，字母不分大小写，只差大小写时小写在前。
///
/// 只对 ASCII 做到一致；中文按码点排，Tauri 版在中文系统上按拼音排。为此引入 ICU 不值得。
fn compare_names(a: &str, b: &str) -> Ordering {
    fn key(c: char) -> (u8, u32) {
        if let Some(i) = PUNCTUATION.find(c) {
            return (1, i as u32);
        }
        match c {
            ' ' => (0, 0),
            '0'..='9' => (2, c as u32),
            _ => (3, c.to_lowercase().next().unwrap_or(c) as u32),
        }
    }
    a.chars()
        .map(key)
        .cmp(b.chars().map(key))
        // 码点上大写在前，反过来比就是小写在前；完全相同才会是 Equal
        .then_with(|| b.cmp(a))
}

/// 虚拟列表里的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub depth: usize,
    pub name: String,
    pub path: String,
    pub kind: RowKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Dir { open: bool },
    File { status: Option<String> },
}

/// 把树压成从上到下的可见行；收起的目录只留它自己那一行。
pub fn visible_rows(nodes: &[TreeNode], is_open: &dyn Fn(&str) -> bool) -> Vec<TreeRow> {
    fn walk(
        nodes: &[TreeNode],
        depth: usize,
        is_open: &dyn Fn(&str) -> bool,
        out: &mut Vec<TreeRow>,
    ) {
        for node in nodes {
            match node {
                TreeNode::File { name, path, status } => out.push(TreeRow {
                    depth,
                    name: name.clone(),
                    path: path.clone(),
                    kind: RowKind::File {
                        status: status.clone(),
                    },
                }),
                TreeNode::Dir {
                    name,
                    path,
                    children,
                } => {
                    let open = is_open(path);
                    out.push(TreeRow {
                        depth,
                        name: name.clone(),
                        path: path.clone(),
                        kind: RowKind::Dir { open },
                    });
                    if open {
                        walk(children, depth + 1, is_open, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, 0, is_open, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(entries: &[(&str, &str)]) -> Vec<TreeNode> {
        build_file_tree(entries.iter().map(|&(path, status)| TreeEntry {
            path,
            status: Some(status),
        }))
    }

    fn modified(paths: &[&str]) -> Vec<TreeNode> {
        tree(&paths.iter().map(|p| (*p, "modified")).collect::<Vec<_>>())
    }

    /// 把树压成 `dir/` 与 `file` 的缩进文本，断言起来比嵌套对象直观
    fn render(nodes: &[TreeNode], is_open: &dyn Fn(&str) -> bool) -> Vec<String> {
        visible_rows(nodes, is_open)
            .into_iter()
            .map(|r| {
                let slash = if matches!(r.kind, RowKind::Dir { .. }) {
                    "/"
                } else {
                    ""
                };
                format!("{}{}{slash}", "  ".repeat(r.depth), r.name)
            })
            .collect()
    }

    fn all(nodes: &[TreeNode]) -> Vec<String> {
        render(nodes, &|_| true)
    }

    #[test]
    fn nests_directories_by_path_segment() {
        let t = modified(&[
            "src/components/RepoTab.tsx",
            "src/engine/types.ts",
            "README.md",
        ]);
        assert_eq!(
            all(&t),
            [
                "src/",
                "  components/",
                "    RepoTab.tsx",
                "  engine/",
                "    types.ts",
                "README.md"
            ]
        );
    }

    #[test]
    fn directories_come_before_files_and_each_kind_is_sorted_by_name() {
        let t = modified(&["z.ts", "a.ts", "b/x.ts", "a/y.ts"]);
        assert_eq!(all(&t), ["a/", "  y.ts", "b/", "  x.ts", "a.ts", "z.ts"]);
    }

    #[test]
    fn conflicts_and_directories_holding_them_come_first() {
        let t = tree(&[
            ("a/plain.ts", "modified"),
            ("z/deep/c.ts", "conflicted"),
            ("z/deep/b.ts", "modified"),
            ("root.ts", "conflicted"),
            ("b.ts", "modified"),
        ]);
        assert_eq!(
            all(&t),
            [
                "z/",
                "  deep/",
                "    c.ts",
                "    b.ts",
                "root.ts",
                "a/",
                "  plain.ts",
                "b.ts"
            ]
        );
    }

    #[test]
    fn files_in_the_same_directory_share_one_node() {
        let t = modified(&["src/a.ts", "src/b.ts", "src/c.ts"]);
        assert_eq!(t.len(), 1);
        assert_eq!(all(&t), ["src/", "  a.ts", "  b.ts", "  c.ts"]);
    }

    #[test]
    fn paths_are_full_prefixes_from_the_root() {
        let rows = visible_rows(&modified(&["src/engine/types.ts"]), &|_| true);
        let paths: Vec<_> = rows.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["src", "src/engine", "src/engine/types.ts"]);
    }

    #[test]
    fn a_repeated_path_keeps_one_node_with_the_last_status() {
        let t = tree(&[("a.ts", "added"), ("a.ts", "modified")]);
        assert_eq!(
            t,
            [TreeNode::File {
                name: "a.ts".into(),
                path: "a.ts".into(),
                status: Some("modified".into())
            }]
        );
    }

    #[test]
    fn backslashes_separate_directories() {
        assert_eq!(
            all(&modified(&["src\\engine\\types.ts"])),
            ["src/", "  engine/", "    types.ts"]
        );
    }

    #[test]
    fn empty_paths_and_extra_slashes_are_ignored() {
        assert_eq!(all(&modified(&["", "/src//a.ts"])), ["src/", "  a.ts"]);
    }

    #[test]
    fn no_input_is_an_empty_tree() {
        assert!(modified(&[]).is_empty());
    }

    #[test]
    fn a_closed_directory_keeps_its_own_row_only() {
        let t = modified(&["src/b.ts", "src/a/x.ts", "README.md"]);
        assert_eq!(
            render(&t, &|d| d != "src/a"),
            ["src/", "  a/", "  b.ts", "README.md"]
        );
        assert_eq!(render(&t, &|d| d != "src"), ["src/", "README.md"]);
    }

    #[test]
    fn ancestors_go_from_the_root_down() {
        let of = |path| open_ancestors(path).collect::<Vec<_>>();
        assert_eq!(of("a/b/c.txt"), ["a", "a/b"]);
        assert!(of("c.txt").is_empty());
    }

    #[test]
    fn names_sort_like_locale_compare() {
        // 期望顺序由 node 的 localeCompare 得出，见决策日志
        let t = modified(&[
            "b", "B", "a10", "a_b", "a-b", "a.b", "A", "a", "1", "_x", "ab",
        ]);
        assert_eq!(
            all(&t),
            ["_x", "1", "a", "A", "a_b", "a-b", "a.b", "a10", "ab", "b", "B"]
        );
    }
}
