//! 本地改动里各种确认框的文案，界面只负责弹出来。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::conflicts::{ConflictCase, ConflictInfo};
use jkk_core::engine::diff::{FileChange, StatusData};
use jkk_core::engine::ops::DiscardPlan;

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

/// 要丢弃的文件、会对它们做什么、确认框怎么说。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discard {
    pub files: Vec<String>,
    pub plan: DiscardPlan,
    pub confirm: Confirm,
}

/// 选中的里面真正能丢弃的文件，顺序同列表。已经不在这个区里的路径会剔掉，所以可能是空的。
/// `Err`：不能丢弃的原因。
pub fn discard_targets(
    paths: &[String],
    section: Section,
    status: &StatusData,
) -> Result<Vec<String>, String> {
    let picked: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let listed_here = match section {
        Section::Unstaged => &status.unstaged,
        Section::Staged => &status.staged,
    };
    let mut files = Vec::new();
    let mut conflicted = 0;
    for f in listed_here {
        // 整个独立的 git 仓库只占一行，路径带斜杠。丢弃它等于连历史一起删掉
        if let Some(dir) = f.path.strip_suffix('/') {
            if picked.contains(dir) || picked.contains(f.path.as_str()) {
                return Err(format!(
                    "没有丢弃任何文件。「{dir}」是一个独立的 git 仓库，丢弃会连它的历史一起删掉。要删的话，请在资源管理器里删"
                ));
            }
        }
        if picked.contains(f.path.as_str()) {
            conflicted += usize::from(f.status == "conflicted");
            files.push(f.path.clone());
        }
    }
    if conflicted > 0 {
        // git 会整批拒绝，什么都不动，但只说一句英文
        return Err(format!(
            "选中的有 {conflicted} 个冲突文件，不能丢弃。先解决冲突，或者不选它们"
        ));
    }
    Ok(files)
}

/// 丢弃之前问什么。移植自 `src/engine/discardConfirm.ts` 的 `describeDiscard`，但能不能恢复
/// 以引擎的 `plan` 为准，不看列表里的状态：`git add -N` 的文件在列表里也是「修改」，
/// 暂存区里却没有它的内容。
///
/// 清单不截断：这一步撤不回来，要能看全会动到哪些文件。
pub fn describe_discard(
    files: Vec<String>,
    plan: DiscardPlan,
    section: Section,
    status: &StatusData,
) -> Discard {
    let staged = section == Section::Staged;
    let gone_set: HashSet<&str> = plan
        .remove
        .iter()
        .chain(&plan.unlink)
        .map(String::as_str)
        .collect();
    let (gone, kept): (Vec<&str>, Vec<&str>) = files
        .iter()
        .map(String::as_str)
        .partition(|f| gone_set.contains(f));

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
        let edited: HashSet<&str> = status
            .unstaged
            .iter()
            .map(|f| f.path.as_str())
            .chain(plan.overwritten.iter().map(String::as_str))
            .collect();
        let both = kept.iter().filter(|f| edited.contains(*f)).count();
        if both > 0 {
            parts.push(format!(
                "其中 {both} 个文件在磁盘上还有没暂存的内容，会一起丢掉。只想移出暂存区的话，用 Unstage。"
            ));
        }
    }
    if !kept.is_empty() {
        let target = if staged {
            " HEAD"
        } else {
            "暂存区的内容"
        };
        parts.push(listed(
            &format!("恢复到{target}（{}）：", kept.len()),
            &kept,
        ));
    }
    let confirm = Confirm {
        title: "Discard changes".to_string(),
        message: parts.join("\n\n"),
        warning: (!gone.is_empty())
            .then(|| listed(&format!("永久删除，无法恢复（{}）：", gone.len()), &gone)),
        ok: "Discard",
    };
    Discard {
        files,
        plan,
        confirm,
    }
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

    fn v(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn files_that_cannot_come_back_are_listed_apart_and_announced_first() {
        let s = status(vec![], vec![]);
        // 列表里都可以是「修改」，能不能恢复只看引擎的计划
        let plan = DiscardPlan {
            restore: v(&["Code/A.cs", "Code/D.cs"]),
            remove: v(&["Code/N.cs"]),
            unlink: v(&["Code/New.cs"]),
            ..Default::default()
        };
        let files = v(&["Code/A.cs", "Code/D.cs", "Code/N.cs", "Code/New.cs"]);
        let c = describe_discard(files, plan, Section::Unstaged, &s).confirm;
        let first = c.message.lines().next().expect("有首行");
        assert!(first.contains("2 个新文件会永久删除"));
        assert!(c
            .message
            .contains("恢复到暂存区的内容（2）：\n  Code/A.cs\n  Code/D.cs"));
        assert!(!c.message.contains("Code/N"));
        assert_eq!(
            c.warning.as_deref(),
            Some("永久删除，无法恢复（2）：\n  Code/N.cs\n  Code/New.cs")
        );

        let restore = DiscardPlan {
            restore: v(&["a"]),
            ..Default::default()
        };
        let c = describe_discard(v(&["a"]), restore, Section::Unstaged, &s).confirm;
        assert!(c.warning.is_none() && !c.message.contains("永久删除"));
        let gone = DiscardPlan {
            unlink: v(&["a"]),
            ..Default::default()
        };
        let c = describe_discard(v(&["a"]), gone, Section::Unstaged, &s).confirm;
        assert!(!c.message.contains("恢复到"));
    }

    #[test]
    fn staged_discard_mentions_content_that_only_exists_on_disk() {
        let s = status(vec![change("both.cs", "modified")], vec![]);
        let say = |file: &str, overwritten: &[&str]| {
            let plan = DiscardPlan {
                restore: v(&[file]),
                overwritten: v(overwritten),
                ..Default::default()
            };
            describe_discard(v(&[file]), plan, Section::Staged, &s)
                .confirm
                .message
        };
        assert!(say("a.cs", &[]).contains("恢复到 HEAD（1）：\n  a.cs"));
        assert!(!say("a.cs", &[]).contains("没暂存"));
        assert!(say("both.cs", &[]).contains("1 个文件在磁盘上还有没暂存的内容"));
        // 被忽略的文件不在 Unstaged 里，靠计划说出来
        assert!(say("ignored.cs", &["ignored.cs"]).contains("1 个文件在磁盘上"));
    }

    #[test]
    fn only_files_still_in_the_section_are_targets() {
        let s = status(
            vec![change("a", "modified"), change("b", "added")],
            vec![change("s", "modified")],
        );
        let t = |paths: &[&str]| discard_targets(&v(paths), Section::Unstaged, &s);
        assert_eq!(t(&[]), Ok(vec![]));
        // 选中之后在外面被暂存或还原了
        assert_eq!(t(&["gone", "s"]), Ok(vec![]));
        assert_eq!(t(&["b", "gone", "a"]), Ok(v(&["a", "b"])));
    }

    #[test]
    fn conflicts_and_nested_repositories_refuse_the_whole_batch() {
        let s = status(
            vec![
                change("c", "conflicted"),
                change("a", "modified"),
                change("nested/", "added"),
            ],
            vec![],
        );
        let why = |paths: &[&str]| {
            discard_targets(&v(paths), Section::Unstaged, &s).expect_err("不能丢弃")
        };
        assert!(why(&["a", "c"]).contains("1 个冲突文件"));
        assert!(why(&["a", "nested"]).contains("独立的 git 仓库"));
        assert!(why(&["nested/"]).contains("独立的 git 仓库"));
    }

    #[test]
    fn the_list_is_never_cut_short() {
        let all: Vec<String> = (0..500).map(|i| format!("F{i}.cs")).collect();
        let plan = DiscardPlan {
            unlink: all[..250].to_vec(),
            restore: all[250..].to_vec(),
            ..Default::default()
        };
        let c = describe_discard(all, plan, Section::Unstaged, &status(vec![], vec![])).confirm;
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
