//! 本地改动里各种确认框的文案，界面只负责弹出来。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::conflicts::{ConflictCase, ConflictInfo};
use jkk_core::engine::diff::FileChange;

/// 确认框的内容。这里的都是危险操作，默认焦点要放在取消上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub title: String,
    pub message: String,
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
        ok: "仍然暂存",
    })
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
