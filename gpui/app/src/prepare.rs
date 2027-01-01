//! 在后台线程把一个文件的改动准备成 `Diff` 控件能显示的样子。
//!
//! 单独一个模块：`gpui_kit::*` 里有个同名的 `test` 宏，和它放在一起时 `#[test]` 会展开失败。

use gpui_kit::component::diff::DiffFile;
use jkk_core::engine::diff::{self, DiffData, FileDiff};
use jkk_core::engine::stage_block::Sides;
use jkk_core::engine::svn_rev_changes::{svn_rev_change_diff, SvnFileChange, SvnRevChanges};
use jkk_core::error::GitError;
use jkk_view::commit::detail::file_note;
use jkk_view::commit::patch::patch_text;
use jkk_view::diff::blocks::{blocks, Block};
use jkk_view::diff::eol::ignore_eol_changes;
use jkk_view::diff::invisible::Marks;
use jkk_view::diff::position::{rows, Row};
use jkk_view::diff::prefs::DiffPrefs;

pub enum Prepared {
    /// 没有行可显示，这是原因
    Note(&'static str),
    Files {
        files: Vec<DiffFile>,
        /// 显示的内容。重读后一字不差时，面板不重建，用户选中的文字才留得住
        patch: String,
        /// 每一行在两侧的行号，切换开关后靠它回到原来那一行
        rows: Vec<Row>,
        /// 标了不可见字符时用的符号，复制时要还原
        marks: Option<Marks>,
        /// 能单独暂存的一块块
        blocks: Vec<Block>,
        /// 读 diff 之前两侧的内容，暂存一块时核对用；没有就不能分块操作
        sides: Option<Sides>,
    },
}

/// 引擎的 diff → patch → 控件的文件。没有行可显示时给出原因。
pub fn prepare(file: &FileDiff, prefs: &DiffPrefs) -> Result<Prepared, String> {
    let mut file = file.clone();
    let mut eol_hidden = false;
    if prefs.ignore_eol && !file.binary {
        (file.hunks, eol_hidden) = ignore_eol_changes(&file.hunks, prefs.effective_context());
    }
    if let Some(note) = file_note(&file, &file.hunks, eol_hidden, prefs.ignore_whitespace) {
        return Ok(Prepared::Note(note));
    }
    let marks = prefs.show_invisibles.then(|| Marks::for_hunks(&file.hunks));
    let patch = patch_text(&file, marks.as_ref());
    DiffFile::parse(&patch)
        .map(|files| Prepared::Files {
            files,
            patch,
            rows: rows(&file.hunks),
            marks,
            blocks: blocks(&file.status, &file.hunks, prefs.full_file),
            sides: None,
        })
        .map_err(|e| format!("第 {} 行：{}", e.line(), e.message()))
}

/// 提交太大、只列了文件时，单独读这一个文件。
pub fn prepare_on_demand(
    repo: &str,
    scope: &str,
    file: &FileDiff,
    prefs: &DiffPrefs,
) -> Result<Prepared, String> {
    let data = diff::read_diff_file(
        repo,
        scope,
        &file.path,
        file.old_path.as_deref(),
        &prefs.backend(),
    )
    .map_err(|e| e.message)?;
    prepare_read(&data, file, prefs)
}

/// 问 SVN 服务器没问到，为什么。svn 自己的说法是英文的，留在后面给会看的人。
pub fn server_error(e: &GitError) -> String {
    let why = match e.code.as_str() {
        "svn_unreachable" => "连不上 SVN 服务器",
        "svn_auth" => "SVN 账号没有通过，或者没有读权限",
        "svn_path_missing" => "SVN 服务器上找不到",
        _ => return format!("{}。", e.message.trim_end_matches('。')),
    };
    format!("{why}（{}）。", e.message.trim())
}

/// 从 SVN 服务器读来的一个文件。
pub fn prepare_from_server(
    repo: &str,
    changes: &SvnRevChanges,
    file: &FileDiff,
    prefs: &DiffPrefs,
) -> Result<Prepared, String> {
    let read = svn_rev_change_diff(repo, changes, &file.path, &prefs.backend());
    let again = |e| format!("{}点一下这个文件再读一次。", server_error(&e));
    match read.map_err(again)? {
        SvnFileChange::Diff(data) => prepare_read(&data, file, prefs),
        SvnFileChange::SameText => Ok(Prepared::Note(match file.status.as_str() {
            "renamed" => "只改了名字或位置，内容没变",
            "copied" => "原样复制来的，内容没变",
            _ => "只改了 SVN 属性，内容没变",
        })),
        SvnFileChange::TooLarge(_) => Ok(Prepared::Note("文件超过 20 MB，没有下载")),
    }
}

/// 单独读来的一个文件；`listed` 是文件列表里的那一项。
fn prepare_read(data: &DiffData, listed: &FileDiff, prefs: &DiffPrefs) -> Result<Prepared, String> {
    match data.files.first() {
        Some(file) => prepare(file, prefs),
        // 忽略空白开着时，只改了空白的文件连这一项都没有
        None => Ok(Prepared::Note(
            file_note(listed, &[], false, prefs.ignore_whitespace).unwrap_or("没有文本改动"),
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言
mod tests {
    use super::*;
    use crate::test_repo::Repo;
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
        // 这里测的是解析器，不能让「忽略换行符」先把行藏掉
        let raw = DiffPrefs {
            ignore_eol: false,
            ..Default::default()
        };
        match prepare(f, &raw).unwrap() {
            Prepared::Files { mut files, .. } if files.len() == 1 => files.remove(0),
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
            prepare(&file("a", "renamed", &[]), &DiffPrefs::default()).unwrap(),
            Prepared::Note("没有文本改动")
        ));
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

        let path = repo.path();
        let prefs = DiffPrefs {
            ignore_eol: false,
            ..Default::default()
        };
        let data = diff::read_diff_with(path, scope.clone(), &prefs.backend()).unwrap();
        assert_eq!(data.files.len(), 6);
        for f in &data.files {
            // 按需单独读的那条路，结果要和整个提交一起读的相同
            let alone = prepare_on_demand(path, &scope, f, &prefs).unwrap();
            if f.path == "bin.dat" {
                assert!(matches!(alone, Prepared::Note("二进制文件，无法按行显示")));
                continue;
            }
            let whole = parsed(f);
            assert_eq!(whole.path().as_ref(), f.path);
            let expected = jkk_view::diff::eol::count_changes(&f.hunks, false);
            assert_eq!(
                (whole.additions(), whole.deletions()),
                expected,
                "{}",
                f.path
            );
            match alone {
                Prepared::Files { files, .. } => assert_eq!(lines(&files[0]), lines(&whole)),
                Prepared::Note(n) => panic!("{}：{n}", f.path),
            }
        }
    }

    #[test]
    fn each_switch_changes_what_a_real_commit_shows() {
        let repo = Repo::new("switches");
        let numbered = |eol: &str, tenth: &str| -> Vec<u8> {
            (1..=20)
                .map(|i| {
                    format!(
                        "{}{eol}",
                        if i == 10 {
                            tenth.into()
                        } else {
                            format!("l{i}")
                        }
                    )
                })
                .collect::<String>()
                .into_bytes()
        };
        repo.write("eol.txt", &numbered("\n", "l10"));
        repo.write("both.txt", &numbered("\n", "l10"));
        repo.write("space.txt", b"a b\n");
        repo.commit();
        repo.write("eol.txt", &numbered("\r\n", "l10"));
        repo.write("both.txt", &numbered("\r\n", "new\t10"));
        repo.write("space.txt", b"a  b\n");
        let scope = repo.commit();
        let path = repo.path();

        // 走「单独读一个文件」那条路，与整个提交一起读的结果相同由上一个用例保证
        let show = |name: &str, prefs: DiffPrefs| -> String {
            let listed = FileDiff {
                path: name.to_string(),
                status: "modified".to_string(),
                old_path: None,
                binary: false,
                hunks: Vec::new(),
            };
            match prepare_on_demand(path, &scope, &listed, &prefs).unwrap() {
                Prepared::Note(note) => note.to_string(),
                Prepared::Files { files, .. } => files[0]
                    .source_lines()
                    .filter(|(p, _)| p.side() == DiffSide::Modified)
                    .map(|(p, text)| format!("{}:{text}|", p.line()))
                    .collect(),
            }
        };
        let base = DiffPrefs::default();
        let raw = DiffPrefs {
            ignore_eol: false,
            ..base
        };

        assert_eq!(
            show("eol.txt", base),
            "只有换行符（CRLF / LF）改动，已按设置忽略"
        );
        assert!(show("eol.txt", raw).starts_with("1:l1|2:l2|"));

        assert_eq!(
            show("both.txt", base),
            "7:l7|8:l8|9:l9|10:new\t10|11:l11|12:l12|13:l13|"
        );
        let one = DiffPrefs {
            context_lines: 1,
            show_invisibles: true,
            ..base
        };
        assert_eq!(show("both.txt", one), "9:l9␍|10:new→10␍|11:l11␍|");
        let full = DiffPrefs {
            full_file: true,
            ..base
        };
        assert_eq!(show("both.txt", full).matches('|').count(), 20);

        assert_eq!(show("space.txt", base), "1:a  b|");
        let no_space = DiffPrefs {
            ignore_whitespace: true,
            ..base
        };
        assert!(show("space.txt", no_space).starts_with("没有文本改动（忽略空白开着"));
    }
}
