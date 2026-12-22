//! 在后台线程把一个文件的改动准备成 `Diff` 控件能显示的样子。
//!
//! 单独一个模块：`gpui_kit::*` 里有个同名的 `test` 宏，和它放在一起时 `#[test]` 会展开失败。

use gpui_kit::component::diff::DiffFile;
use jkk_core::engine::diff::{self, DiffViewOptions, FileDiff};
use jkk_view::commit::detail::file_note;
use jkk_view::commit::patch::patch_text;

pub enum Prepared {
    /// 没有行可显示，这是原因
    Note(&'static str),
    Files(Vec<DiffFile>),
}

/// 引擎的 diff → patch → 控件的文件。没有行可显示时给出原因。
pub fn prepare(file: &FileDiff) -> Result<Prepared, String> {
    if let Some(note) = file_note(file) {
        return Ok(Prepared::Note(note));
    }
    DiffFile::parse(&patch_text(file))
        .map(Prepared::Files)
        .map_err(|e| format!("第 {} 行：{}", e.line(), e.message()))
}

/// 提交太大、只列了文件时，单独读这一个文件。
pub fn prepare_on_demand(repo: &str, scope: &str, file: &FileDiff) -> Result<Prepared, String> {
    let data = diff::read_diff_file(
        repo,
        scope,
        &file.path,
        file.old_path.as_deref(),
        &DiffViewOptions::default(),
    )
    .map_err(|e| e.message)?;
    match data.files.first() {
        Some(file) => prepare(file),
        None => Ok(Prepared::Note("没有文本改动")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言
mod tests {
    use super::*;
    use gpui_kit::component::diff::DiffSide;
    use jkk_core::engine::diff::{DiffHunk, DiffLine};

    fn file(path: &str, status: &str, hunks: &[(u32, u32, &[&str])]) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            status: status.to_string(),
            old_path: None,
            binary: false,
            hunks: hunks
                .iter()
                .map(|(old_start, new_start, lines)| DiffHunk {
                    old_start: *old_start,
                    new_start: *new_start,
                    header: String::new(),
                    lines: lines
                        .iter()
                        .map(|l| DiffLine {
                            origin: l.chars().next().unwrap(),
                            content: l.chars().skip(1).collect(),
                            old_lineno: None,
                            new_lineno: None,
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    fn parsed(f: &FileDiff) -> DiffFile {
        match prepare(f).unwrap() {
            Prepared::Files(mut files) if files.len() == 1 => files.remove(0),
            _ => panic!("应当解析出一个文件"),
        }
    }

    /// 解析器读出来的行：（旧侧?，行号，内容）
    fn lines(f: &DiffFile) -> Vec<(bool, usize, String)> {
        f.source_lines()
            .map(|(p, text)| (p.side() == DiffSide::Original, p.line(), text.to_string()))
            .collect()
    }

    #[test]
    fn lines_and_numbers_survive_the_round_trip() {
        let f = parsed(&file(
            "src/a.rs",
            "modified",
            &[(3, 3, &[" x", "-y", "+z", "+w"]), (20, 21, &["-q"])],
        ));
        assert_eq!((f.additions(), f.deletions()), (2, 2));
        assert_eq!(
            lines(&f),
            [
                (false, 3, "x".to_string()),
                (true, 4, "y".to_string()),
                (false, 4, "z".to_string()),
                (false, 5, "w".to_string()),
                (true, 20, "q".to_string()),
            ]
        );
    }

    #[test]
    fn odd_paths_survive_the_round_trip() {
        for path in [
            "目录/中文 名.txt",
            "a b/c d.txt",
            "tab\there",
            "quo\"te",
            "a/b/a/x",
            "dev/null",
        ] {
            let f = parsed(&file(path, "modified", &[(1, 1, &["-a", "+b"])]));
            assert_eq!(f.path().as_ref(), path);
        }
    }

    #[test]
    fn added_and_deleted_files_have_one_side() {
        let added = parsed(&file("n", "added", &[(0, 1, &["+a", "+b"])]));
        assert!(added.original_path().is_none());
        assert_eq!(added.additions(), 2);
        let deleted = parsed(&file("n", "deleted", &[(1, 0, &["-a"])]));
        assert!(deleted.modified_path().is_none());
        assert_eq!(deleted.deletions(), 1);
    }

    #[test]
    fn code_that_looks_like_diff_syntax_stays_code() {
        // 删掉一行 `-- x`、加一行 `++ y`，在 patch 里就是 `--- x` 和 `+++ y`
        let f = parsed(&file(
            "q.sql",
            "modified",
            &[(
                1,
                1,
                &[
                    "--- x",
                    "+++ y",
                    " @@ -1 +1 @@",
                    " diff --git a/x b/x",
                    "+\\ No newline at end of file",
                ],
            )],
        ));
        let text: Vec<String> = lines(&f).into_iter().map(|(_, _, t)| t).collect();
        assert_eq!(
            text,
            [
                "-- x",
                "++ y",
                "@@ -1 +1 @@",
                "diff --git a/x b/x",
                "\\ No newline at end of file"
            ]
        );
    }

    #[test]
    fn crlf_only_changes_are_still_two_lines() {
        let f = parsed(&file("a", "modified", &[(1, 1, &["-x", "+x\r"])]));
        assert_eq!((f.additions(), f.deletions()), (1, 1));
    }

    #[test]
    fn files_without_lines_become_a_note() {
        assert!(matches!(
            prepare(&file("a", "renamed", &[])).unwrap(),
            Prepared::Note("没有文本改动")
        ));
    }

    /// 临时 fixture 仓库，用完删掉。不为一个测试给这个 crate 加 tempfile 依赖。
    struct Repo(std::path::PathBuf);

    impl Repo {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("jkk-prepare-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let repo = Repo(dir);
            repo.git(&["init", "-q"]);
            repo.git(&["config", "user.name", "Test"]);
            repo.git(&["config", "user.email", "test@test.com"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo
        }

        fn git(&self, args: &[&str]) {
            let ok = std::process::Command::new("git")
                .current_dir(&self.0)
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        }

        fn write(&self, path: &str, content: &[u8]) {
            std::fs::write(self.0.join(path), content).unwrap();
        }

        fn commit(&self) -> String {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "c"]);
            let path = self.0.to_str().unwrap();
            let graph = jkk_core::engine::graph::load(path).unwrap();
            format!("commit:{}", graph.commits[0].id)
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn real_diffs_from_a_repository_parse() {
        let repo = Repo::new("real");
        repo.write("中文 名.txt", b"a\nb\nc\n");
        repo.write("crlf.txt", b"x\r\ny\r\n");
        repo.write("gone.txt", b"1\n2\n");
        repo.write("tail.txt", b"no newline");
        repo.write("bin.dat", b"\0\x01");
        repo.commit();
        repo.write("中文 名.txt", b"a\nB\nc\n");
        repo.write("crlf.txt", b"x\ny\n");
        std::fs::remove_file(repo.0.join("gone.txt")).unwrap();
        repo.write("tail.txt", b"no newline\n");
        repo.write("bin.dat", b"\0\x02");
        repo.write("new.txt", b"n\n");
        let scope = repo.commit();

        let path = repo.0.to_str().unwrap();
        let data = diff::read_diff(path, scope.clone()).unwrap();
        assert_eq!(data.files.len(), 6);
        for f in &data.files {
            // 按需单独读的那条路，结果要和整个提交一起读的相同
            let alone = prepare_on_demand(path, &scope, f).unwrap();
            if f.path == "bin.dat" {
                assert!(matches!(alone, Prepared::Note("二进制文件，无法按行显示")));
                continue;
            }
            let whole = parsed(f);
            assert_eq!(whole.path().as_ref(), f.path);
            let expected = jkk_view::commit::detail::count_changes(&f.hunks);
            assert_eq!(
                (whole.additions(), whole.deletions()),
                expected,
                "{}",
                f.path
            );
            match alone {
                Prepared::Files(files) => assert_eq!(lines(&files[0]), lines(&whole)),
                Prepared::Note(n) => panic!("{}：{n}", f.path),
            }
        }
    }
}
