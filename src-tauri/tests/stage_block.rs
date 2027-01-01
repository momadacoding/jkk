#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 只暂存 / 取消暂存一块（`engine::stage_block`）。
//!
//! 对照物是真 git：所有块都暂存完，暂存区要和 `git add` 整个文件得到同一个 blob；全部取消完，
//! 要回到 HEAD 的 blob。全部在临时仓库里跑。

use app_lib::engine::diff::{read_diff_with, DiffHunk, DiffViewOptions};
use app_lib::engine::stage_block::{sides, stage, unstage, Sides};
use app_lib::error::GitError;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

struct Repo(TempDir);

impl Repo {
    fn new() -> Self {
        let repo = Repo(TempDir::new().unwrap());
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.email", "t@t.com"]);
        repo.git(&["config", "user.name", "T"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo
    }

    /// 已提交 `old`，磁盘上是 `new`。
    fn changed(file: &str, old: &[u8], new: &[u8]) -> Self {
        let repo = Self::new();
        repo.write(file, old);
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "c"]);
        repo.write(file, new);
        repo
    }

    fn dir(&self) -> &Path {
        self.0.path()
    }

    fn root(&self) -> &str {
        self.dir().to_str().unwrap()
    }

    fn git(&self, args: &[&str]) -> Vec<u8> {
        let out = Command::new("git")
            .current_dir(self.dir())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}：{out:?}");
        out.stdout
    }

    fn write(&self, file: &str, content: &[u8]) {
        fs::write(self.dir().join(file), content).unwrap();
    }

    fn staged(&self, file: &str) -> Vec<u8> {
        self.git(&["cat-file", "blob", &format!(":{file}")])
    }

    fn blocks(&self, scope: &str, file: &str, view: &DiffViewOptions) -> Vec<DiffHunk> {
        let data = read_diff_with(self.root(), format!("{scope}:{file}"), view).unwrap();
        data.files.first().map_or(Vec::new(), |f| f.hunks.clone())
    }

    fn unstaged(&self, file: &str) -> Vec<DiffHunk> {
        self.blocks("unstaged", file, &DiffViewOptions::default())
    }

    /// 刚读完 diff 就点。
    fn stage(&self, file: &str, block: &DiffHunk) -> Result<(), GitError> {
        stage(self.root(), file, block, &self.sides(file, false))
    }

    fn unstage(&self, file: &str, block: &DiffHunk) -> Result<(), GitError> {
        unstage(self.root(), file, block, &self.sides(file, true))
    }

    fn sides(&self, file: &str, staged: bool) -> Sides {
        sides(self.root(), file, staged).unwrap()
    }
}

/// 30 行，第 2、15、29 行可以各改各的，成三块。
fn text(two: &str, middle: &str, last: &str) -> String {
    (1..=30)
        .map(|n| match n {
            2 => two.to_string(),
            15 => middle.to_string(),
            29 => last.to_string(),
            n => format!("{n}\n"),
        })
        .collect()
}

fn three() -> Repo {
    let old = text("two\n", "middle\n", "last\n");
    let new = text("TWO\nand more\n", "", "LAST\n");
    Repo::changed("a.txt", old.as_bytes(), new.as_bytes())
}

#[test]
fn one_block_goes_in_and_the_rest_stays_out() {
    let repo = three();
    let blocks = repo.unstaged("a.txt");
    assert_eq!(blocks.len(), 3);
    repo.stage("a.txt", &blocks[1]).unwrap();
    assert_eq!(
        String::from_utf8(repo.staged("a.txt")).unwrap(),
        text("two\n", "", "last\n")
    );
    assert_eq!(repo.unstaged("a.txt").len(), 2);
    // 磁盘上的文件一个字节都不动
    assert_eq!(
        fs::read_to_string(repo.dir().join("a.txt")).unwrap(),
        text("TWO\nand more\n", "", "LAST\n")
    );
}

#[test]
fn one_block_comes_back_out() {
    let repo = three();
    repo.git(&["add", "a.txt"]);
    let blocks = repo.blocks("staged", "a.txt", &DiffViewOptions::default());
    repo.unstage("a.txt", &blocks[0]).unwrap();
    assert_eq!(
        String::from_utf8(repo.staged("a.txt")).unwrap(),
        text("two\n", "", "LAST\n")
    );
}

/// 一块一块放进去，每放一块重读一次；再一块一块拿出来。`pick` 决定先动哪一块。
fn round_trip(repo: &Repo, file: &str, view: &DiffViewOptions, pick: fn(usize) -> usize) {
    let head = repo.staged(file);
    for _ in 0..100 {
        let blocks = repo.blocks("unstaged", file, view);
        if blocks.is_empty() {
            break;
        }
        repo.stage(file, &blocks[pick(blocks.len())]).unwrap();
    }
    let ours = repo.staged(file);
    repo.git(&["add", file]);
    assert_eq!(ours, repo.staged(file), "应和整个文件暂存一样");
    for _ in 0..100 {
        let blocks = repo.blocks("staged", file, view);
        if blocks.is_empty() {
            break;
        }
        repo.unstage(file, &blocks[pick(blocks.len())]).unwrap();
    }
    assert_eq!(repo.staged(file), head, "全部拿出来应回到 HEAD");
    repo.git(&["reset", "-q"]);
}

#[test]
fn all_blocks_together_equal_the_whole_file() {
    let gbk = b"\xc4\xe3\n1\n2\n3\n4\n5\n6\n7\n8\n\xba\xc3\n".to_vec();
    let mut gbk_new = gbk.clone();
    gbk_new.splice(0..2, *b"\xce\xd2");
    gbk_new.extend_from_slice(b"\xb5\xc4");
    let cases: [(&[u8], &[u8]); 9] = [
        // 末尾换行：去掉、补上、之后又接一行
        (b"a\nb\n", b"a\nb"),
        (b"a\nb", b"a\nb\n"),
        (b"a\nb", b"a\nb\nc"),
        // 头尾加行、删行
        (b"a\nb\nc\n", b"0\na\nb\nc\nd\n"),
        (b"0\na\nb\nc\nd\n", b"a\nb\nc\n"),
        // CRLF、混用、不是 UTF-8
        (
            b"a\r\nb\r\nc\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n",
            b"a\r\nB\r\nc\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\n9",
        ),
        (&gbk, &gbk_new),
        // 清空、从空开始
        (b"a\nb\n", b""),
        (b"", b"a\nb\n"),
    ];
    for (old, new) in cases {
        for context_lines in [Some(0), Some(1), None, Some(1000)] {
            let view = DiffViewOptions {
                context_lines,
                ..DiffViewOptions::default()
            };
            let repo = Repo::changed("a.txt", old, new);
            round_trip(&repo, "a.txt", &view, |_| 0);
            round_trip(&repo, "a.txt", &view, |n| n - 1);
        }
    }
}

#[test]
fn many_generated_edits_round_trip() {
    let mut seed = 7u32;
    let mut roll = |n: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) % n
    };
    for _ in 0..12 {
        let old: Vec<String> = (0..40).map(|_| format!("{}\n", roll(6))).collect();
        let mut new = Vec::new();
        for line in &old {
            match roll(8) {
                0 => {}
                1 => new.push(format!("x{}\n", roll(3))),
                2 => new.extend([line.clone(), format!("y{}\n", roll(3))]),
                _ => new.push(line.clone()),
            }
        }
        let repo = Repo::changed("a.txt", old.concat().as_bytes(), new.concat().as_bytes());
        let view = DiffViewOptions {
            context_lines: Some(roll(4)),
            ..DiffViewOptions::default()
        };
        round_trip(&repo, "a.txt", &view, |n| n / 2);
    }
}

#[test]
fn hidden_whitespace_changes_stay_out() {
    let repo = Repo::changed("a.txt", b"  a\nb\nc\n", b"a\nB\nc\n");
    let view = DiffViewOptions {
        ignore_whitespace: true,
        ..DiffViewOptions::default()
    };
    let blocks = repo.blocks("unstaged", "a.txt", &view);
    repo.stage("a.txt", &blocks[0]).unwrap();
    // 第一行的缩进也改了，但看不见，所以不带上
    assert_eq!(repo.staged("a.txt"), b"  a\nB\nc\n");
    assert_eq!(repo.unstaged("a.txt").len(), 1);

    // 反过来：都暂存了，只退看得见的
    repo.git(&["add", "a.txt"]);
    let blocks = repo.blocks("staged", "a.txt", &view);
    repo.unstage("a.txt", &blocks[0]).unwrap();
    assert_eq!(repo.staged("a.txt"), b"a\nb\nc\n");
}

/// 原来最后一行没有换行，补换行这件事被「忽略空白」藏了起来，后面又接了一行。
#[test]
fn a_line_added_after_an_unfinished_one_does_not_join_it() {
    let repo = Repo::changed("a.txt", b"a\nb", b"a\nb \nc\n");
    let view = DiffViewOptions {
        ignore_whitespace: true,
        ..DiffViewOptions::default()
    };
    for block in repo.blocks("unstaged", "a.txt", &view) {
        repo.stage("a.txt", &block).unwrap();
    }
    let staged = repo.staged("a.txt");
    assert!(staged.ends_with(b"\nc\n"), "{staged:?}");
}

/// 显示之后又变过：不管块里的行还对不对得上，都不动。
#[test]
fn a_file_that_changed_since_is_left_alone() {
    let ten = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
    let more = ten.replace("5\n", "5\nX\n");
    // 纯新增、纯删除在一侧没有行可比，上下文 0 行时更是一行都没有
    for context_lines in [Some(0), None] {
        let view = DiffViewOptions {
            context_lines,
            ..DiffViewOptions::default()
        };
        for (old, new) in [(ten, more.as_str()), (more.as_str(), ten)] {
            let repo = Repo::changed("a.txt", old.as_bytes(), new.as_bytes());
            let (block, seen) = (
                repo.blocks("unstaged", "a.txt", &view).remove(0),
                repo.sides("a.txt", false),
            );
            stage(repo.root(), "a.txt", &block, &seen).unwrap();
            assert_eq!(repo.staged("a.txt"), new.as_bytes());
            let err = stage(repo.root(), "a.txt", &block, &seen).unwrap_err();
            assert_eq!(err.code, "block_changed", "同一块点了两次");
            assert_eq!(repo.staged("a.txt"), new.as_bytes());

            let (block, seen) = (
                repo.blocks("staged", "a.txt", &view).remove(0),
                repo.sides("a.txt", true),
            );
            unstage(repo.root(), "a.txt", &block, &seen).unwrap();
            let err = unstage(repo.root(), "a.txt", &block, &seen).unwrap_err();
            assert_eq!(err.code, "block_changed");
            assert_eq!(repo.staged("a.txt"), old.as_bytes());
        }
    }
}

#[test]
fn a_line_that_is_not_utf8_is_not_mistaken_for_another() {
    // 界面上这几行都显示不出来，看着一样
    let (old, new) = (b"\xc4\xe3\n\xba\xc3\n", b"\xc4\xe3\n\xce\xd2\n");
    let repo = Repo::changed("a.txt", old, new);
    let (block, seen) = (repo.unstaged("a.txt").remove(0), repo.sides("a.txt", false));
    repo.write("a.txt", b"\xb5\xc4\n\xc4\xe3\n\xce\xd2\n");
    let err = stage(repo.root(), "a.txt", &block, &seen).unwrap_err();
    assert_eq!(err.code, "block_changed");
    assert_eq!(repo.staged("a.txt"), old);
}

#[test]
fn a_file_rewritten_by_a_filter_is_refused_and_says_why() {
    let repo = Repo::changed("a.txt", b"a\nb\n", b"a\nB\n");
    repo.git(&["config", "filter.up.clean", "sed s/^/x/"]);
    repo.write(".gitattributes", b"a.txt filter=up\n");
    let err = repo.stage("a.txt", &repo.unstaged("a.txt")[0]).unwrap_err();
    assert_eq!(err.code, "block_converted");
    assert_eq!(repo.staged("a.txt"), b"a\nb\n");
}

/// 存进去的换行符要和 `git add` 一样：开着 autocrlf，暂存区里原来是 CRLF 的文件不转，LF 的转。
#[test]
fn line_endings_are_stored_as_git_add_would() {
    let lines = |eol: &str, two: &str| {
        (1..=30)
            .map(|n| match n {
                2 | 28 => format!("{two}{eol}"),
                n => format!("{n}{eol}"),
            })
            .collect::<String>()
    };
    for stored in ["\n", "\r\n"] {
        let repo = Repo::changed(
            "a.txt",
            lines(stored, "x").as_bytes(),
            lines("\r\n", "y").as_bytes(),
        );
        repo.git(&["config", "core.autocrlf", "true"]);
        round_trip(&repo, "a.txt", &DiffViewOptions::default(), |_| 0);
    }
}

#[test]
fn the_name_is_taken_literally_and_nothing_else_is_touched() {
    let repo = Repo::changed("[a],b 中.txt", b"1\n", b"2\n");
    repo.write("a", b"other\n");
    repo.git(&["add", "a"]);
    let index = repo.git(&["ls-files", "-s", "a"]);
    let blocks = repo.unstaged("[a],b 中.txt");
    repo.stage("[a],b 中.txt", &blocks[0]).unwrap();
    assert_eq!(repo.staged("[a],b 中.txt"), b"2\n");
    assert_eq!(repo.git(&["ls-files", "-s", "a"]), index);
    // 临时文件不留在 .git 里
    let left: Vec<_> = fs::read_dir(repo.dir().join(".git"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("mygitclient-"))
        .collect();
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn an_untracked_file_is_refused() {
    let repo = Repo::new();
    repo.write("a.txt", b"1\n");
    let err = sides(repo.root(), "a.txt", false).unwrap_err();
    assert_eq!(err.code, "block_unsupported");
}

#[cfg(unix)]
#[test]
fn the_executable_bit_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let repo = three();
    let file = repo.dir().join("a.txt");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    let blocks = repo.unstaged("a.txt");
    repo.stage("a.txt", &blocks[0]).unwrap();
    // 权限的改动不属于哪一块，留在外面
    assert!(repo
        .git(&["ls-files", "-s", "a.txt"])
        .starts_with(b"100644"));
}
