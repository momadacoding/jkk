//! 本地改动里各种确认框的文案，界面只负责弹出来。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::conflicts::{ConflictCase, ConflictInfo};
use jkk_core::engine::diff::{FileChange, StatusData};

use super::selection::Section;

/// 确认框的内容。这里的都是危险操作，默认焦点要放在取消上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub title: String,
    pub message: String,
    /// 无法挽回的那部分，用红字
    pub warning: Option<String>,
    pub ok: &'static str,
}

/// 要暂存的文件里有还留着冲突标记的，返回确认框；不用拦时返回 None。
/// 移植自 `src/engine/conflicts.ts` 的 `describeStageConflicts`。
///
/// `git add` 不检查冲突标记，暂存即「标记为已解决」，所以每个暂存入口都要先过这里。
/// 冲突信息还没读到（`conflicts` 为 None，或里面没有这个文件）也拦：没读到不等于没有标记。
/// 取消后这一批都不暂存。
pub fn stage_conflicts(
    paths: &[String],
    unstaged: &[FileChange],
    conflicts: Option<&[ConflictInfo]>,
) -> Option<Confirm> {
    // 全部暂存可能有几万个文件，逐个扫列表是平方级
    let picked: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let cases: HashMap<&str, ConflictCase> = conflicts
        .unwrap_or_default()
        .iter()
        .map(|c| (c.path.as_str(), c.case))
        .collect();
    let (mut markers, mut unknown) = (Vec::new(), Vec::new());
    for f in unstaged {
        let path = f.path.as_str();
        if f.status != "conflicted" || !picked.contains(path) {
            continue;
        }
        match cases.get(path) {
            None => unknown.push(path),
            Some(ConflictCase::Markers) => markers.push(path),
            Some(_) => {}
        }
    }
    let flagged = markers.len() + unknown.len();
    let title = match (markers.as_slice(), unknown.as_slice()) {
        ([], []) => return None,
        ([path], []) => format!("{path} 里还有冲突标记"),
        ([], [path]) => format!("无法确认 {path} 里有没有冲突标记"),
        _ => format!("{flagged} 个文件可能还有冲突标记"),
    };
    let mut parts =
        vec!["暂存即标记为已解决，冲突标记会随下一次提交进入历史。仍然暂存？".to_string()];
    if !markers.is_empty() {
        parts.push(listed(
            &format!("还有冲突标记（{}）：", markers.len()),
            &markers,
        ));
    }
    if !unknown.is_empty() {
        parts.push(listed(
            &format!("还没读到冲突信息，无法确认（{}）：", unknown.len()),
            &unknown,
        ));
    }
    if paths.len() > flagged {
        parts.push(format!("取消的话，这一批 {} 个文件都不暂存。", paths.len()));
    }
    Some(Confirm {
        title,
        message: parts.join("\n\n"),
        warning: None,
        ok: "仍然暂存",
    })
}

/// 要丢弃的文件和确认框。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discard {
    /// 还在这个区里的文件，顺序同列表
    pub files: Vec<String>,
    pub confirm: Confirm,
}

/// 丢弃之前问什么。移植自 `src/engine/discardConfirm.ts` 的 `describeDiscard`。
///
/// `Ok(None)`：没有可丢弃的，已经不在这个区里的路径会剔掉。`Err`：不能丢弃的原因。
/// 清单不截断：这一步撤不回来，要能看全会动到哪些文件。
pub fn discard(
    paths: &[String],
    section: Section,
    status: &StatusData,
) -> Result<Option<Discard>, String> {
    let picked: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let (listed_here, staged) = match section {
        Section::Unstaged => (&status.unstaged, false),
        Section::Staged => (&status.staged, true),
    };
    let targets: Vec<&FileChange> = listed_here
        .iter()
        .filter(|f| picked.contains(f.path.as_str()))
        .collect();
    if targets.is_empty() {
        return Ok(None);
    }
    let conflicted = targets.iter().filter(|f| f.status == "conflicted").count();
    if conflicted > 0 {
        // git 会整批拒绝，什么都不动，但只说一句英文
        return Err(format!(
            "选中的有 {conflicted} 个冲突文件，不能丢弃。先解决冲突，或者不选它们"
        ));
    }
    // Unstaged 里的新增就是未跟踪文件；Staged 里的新增 HEAD 里也没有，引擎会把它从磁盘删掉。
    // 两种都没有可以恢复的版本
    let is_new = |f: &&FileChange| matches!(f.status.as_str(), "added" | "renamed" | "copied");
    let (gone, kept): (Vec<&FileChange>, Vec<&FileChange>) =
        targets.iter().partition(|f| is_new(f));
    let names = |files: &[&FileChange]| files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
    let list = |heading: String, files: &[String]| {
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        listed(&heading, &files)
    };
    let (gone, kept) = (names(&gone), names(&kept));

    // 代价写在第一行：清单长的时候红字在最下面，而按钮不滚动也点得到
    let mut parts = vec![if gone.is_empty() {
        "丢弃以下改动？".to_string()
    } else {
        format!(
            "丢弃以下改动？其中 {} 个新文件会永久删除，无法恢复（列在最下面）。",
            gone.len()
        )
    }];
    if staged {
        let also: HashSet<&str> = status.unstaged.iter().map(|f| f.path.as_str()).collect();
        let both = targets
            .iter()
            .filter(|f| also.contains(f.path.as_str()))
            .count();
        if both > 0 {
            parts.push(format!(
                "其中 {both} 个文件还有没暂存的改动，会一起丢掉。只想移出暂存区的话，用 Unstage。"
            ));
        }
    }
    if !kept.is_empty() {
        let target = if staged {
            " HEAD"
        } else {
            "暂存区的内容"
        };
        parts.push(list(format!("恢复到{target}（{}）：", kept.len()), &kept));
    }
    Ok(Some(Discard {
        files: targets.iter().map(|f| f.path.clone()).collect(),
        confirm: Confirm {
            title: "Discard changes".to_string(),
            message: parts.join("\n\n"),
            warning: (!gone.is_empty())
                .then(|| list(format!("永久删除，无法恢复（{}）：", gone.len()), &gone)),
            ok: "Discard",
        },
    }))
}

fn listed(heading: &str, paths: &[&str]) -> String {
    let mut out = heading.to_string();
    for p in paths {
        out.push_str("\n  ");
        out.push_str(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unstaged() -> Vec<FileChange> {
        [
            ("c.txt", "conflicted"),
            ("clean.txt", "conflicted"),
            ("img.png", "conflicted"),
            ("du.txt", "conflicted"),
            ("a.txt", "modified"),
        ]
        .map(|(path, status)| FileChange {
            path: path.to_string(),
            status: status.to_string(),
            additions: 0,
            deletions: 0,
        })
        .to_vec()
    }

    fn infos() -> Vec<ConflictInfo> {
        [
            ("c.txt", ConflictCase::Markers),
            ("clean.txt", ConflictCase::NoMarkers),
            ("img.png", ConflictCase::NotTextMerged),
            ("du.txt", ConflictCase::DeleteModify),
        ]
        .map(|(path, case)| ConflictInfo {
            path: path.to_string(),
            code: "UU".to_string(),
            base: None,
            ours: None,
            theirs: None,
            case,
            reason: None,
            driver: None,
            same_as_head: false,
        })
        .to_vec()
    }

    fn ask(paths: &[&str], conflicts: Option<&[ConflictInfo]>) -> Option<Confirm> {
        let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        stage_conflicts(&paths, &unstaged(), conflicts)
    }

    #[test]
    fn files_without_markers_are_not_held_up() {
        assert_eq!(ask(&["a.txt"], Some(&infos())), None);
        assert_eq!(
            ask(&["clean.txt", "img.png", "du.txt", "a.txt"], Some(&infos())),
            None
        );
        assert_eq!(ask(&[], None), None);
        // 冲突信息没读到，但要暂存的都是普通文件
        assert_eq!(ask(&["a.txt"], None), None);
    }

    #[test]
    fn a_file_with_markers_is_named_and_the_whole_batch_waits() {
        let one = ask(&["c.txt"], Some(&infos())).expect("要确认");
        assert_eq!(one.title, "c.txt 里还有冲突标记");
        assert!(!one.message.contains("都不暂存"));
        let mixed = ask(&["a.txt", "c.txt", "clean.txt"], Some(&infos())).expect("要确认");
        assert!(mixed.message.contains("c.txt"));
        assert!(!mixed.message.contains("clean.txt"));
        assert!(mixed.message.contains("这一批 3 个文件都不暂存"));
    }

    fn change(path: &str, status: &str) -> FileChange {
        FileChange {
            path: path.to_string(),
            status: status.to_string(),
            additions: 0,
            deletions: 0,
        }
    }

    fn status(unstaged: Vec<FileChange>, staged: Vec<FileChange>) -> StatusData {
        StatusData { unstaged, staged }
    }

    fn drop(paths: &[&str], section: Section, status: &StatusData) -> Option<Discard> {
        let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        discard(&paths, section, status).expect("可以丢弃")
    }

    #[test]
    fn files_that_cannot_come_back_are_listed_apart_and_announced_first() {
        let s = status(
            vec![
                change("Code/A.cs", "modified"),
                change("Code/D.cs", "deleted"),
                change("Code/New.cs", "added"),
            ],
            vec![],
        );
        let d = drop(
            &["Code/New.cs", "Code/A.cs", "Code/D.cs"],
            Section::Unstaged,
            &s,
        )
        .expect("要确认");
        assert_eq!(d.files, ["Code/A.cs", "Code/D.cs", "Code/New.cs"]);
        let c = d.confirm;
        let first = c.message.lines().next().expect("有首行");
        assert!(first.contains("1 个新文件会永久删除"));
        assert!(c.message.contains("恢复到暂存区的内容（2）：\n  Code/A.cs"));
        assert!(!c.message.contains("Code/New.cs"));
        assert_eq!(
            c.warning.as_deref(),
            Some("永久删除，无法恢复（1）：\n  Code/New.cs")
        );

        let c = drop(&["Code/A.cs"], Section::Unstaged, &s)
            .expect("要确认")
            .confirm;
        assert!(c.warning.is_none() && !c.message.contains("永久删除"));
        let c = drop(&["Code/New.cs"], Section::Unstaged, &s)
            .expect("要确认")
            .confirm;
        assert!(!c.message.contains("恢复到"));
    }

    #[test]
    fn a_new_file_in_staged_is_deleted_from_disk_so_it_says_so() {
        let s = status(
            vec![change("both.cs", "modified")],
            vec![
                change("both.cs", "modified"),
                change("a.cs", "modified"),
                change("new.cs", "added"),
            ],
        );
        let c = drop(&["a.cs", "new.cs"], Section::Staged, &s)
            .expect("要确认")
            .confirm;
        assert!(c.message.contains("恢复到 HEAD（1）：\n  a.cs"));
        assert!(!c.message.contains("没暂存"));
        assert!(c.warning.is_some_and(|w| w.contains("new.cs")));
        let c = drop(&["both.cs"], Section::Staged, &s)
            .expect("要确认")
            .confirm;
        assert!(c.message.contains("1 个文件还有没暂存的改动"));
    }

    #[test]
    fn nothing_left_to_discard_asks_nothing() {
        let s = status(vec![change("a", "modified")], vec![change("s", "modified")]);
        assert_eq!(drop(&[], Section::Unstaged, &s), None);
        // 选中之后在外面被暂存或还原了
        assert_eq!(drop(&["gone", "s"], Section::Unstaged, &s), None);
        let left = drop(&["gone", "a"], Section::Unstaged, &s).expect("要确认");
        assert_eq!(left.files, ["a"]);
    }

    #[test]
    fn conflicted_files_refuse_the_whole_batch() {
        let s = status(
            vec![change("c", "conflicted"), change("a", "modified")],
            vec![],
        );
        let paths = ["a".to_string(), "c".to_string()];
        let why = discard(&paths, Section::Unstaged, &s).expect_err("不能丢弃");
        assert!(why.contains("1 个冲突文件"));
    }

    #[test]
    fn the_list_is_never_cut_short() {
        let many: Vec<FileChange> = (0..500)
            .map(|i| {
                change(
                    &format!("F{i}.cs"),
                    if i < 250 { "added" } else { "modified" },
                )
            })
            .collect();
        let all: Vec<String> = many.iter().map(|f| f.path.clone()).collect();
        let d = discard(&all, Section::Unstaged, &status(many, vec![]));
        let c = d.expect("可以").expect("要确认").confirm;
        assert!(c.message.contains("F499.cs"));
        assert!(c.warning.is_some_and(|w| w.contains("F249.cs")));
    }

    #[test]
    fn unread_conflict_info_counts_as_possibly_marked() {
        for conflicts in [None, Some(&[][..])] {
            let c = ask(&["clean.txt"], conflicts).expect("要确认");
            assert_eq!(c.title, "无法确认 clean.txt 里有没有冲突标记");
            assert!(c.message.contains("还没读到冲突信息"));
        }
        let only_c: Vec<_> = infos().into_iter().take(1).collect();
        let both = ask(&["c.txt", "clean.txt"], Some(&only_c)).expect("要确认");
        assert_eq!(both.title, "2 个文件可能还有冲突标记");
        assert!(both.message.contains("还有冲突标记（1）"));
        assert!(both.message.contains("无法确认（1）"));
    }
}
