//! 选中冲突文件时，右侧说什么、给哪些按钮。移植自 `src/engine/conflictView.ts`。
//!
//! 任何情况都不说「已解决」：git 的 index 仍是冲突，只有暂存了才算。

use jkk_core::engine::conflicts::{ConflictCase, ConflictInfo, NotTextReason, Side, StageInfo};

use super::confirm::Confirm;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictAction {
    OpenMerge,
    Stage,
    /// 一边改一边没有：保留改过的
    Keep,
    /// 一边改一边没有：删掉
    Delete,
    /// 二进制文件整个取一边
    Take(Side),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConflictView {
    pub heading: String,
    pub body: String,
    /// 下面要不要接着显示 HEAD 对比工作区的 diff
    pub show_diff: bool,
    /// 工作区与 HEAD 逐字节相同，用这句话代替 diff
    pub same_as_head: Option<&'static str>,
    pub actions: Vec<ConflictAction>,
}

/// 「用哪一边」按正在做的操作起名：rebase 里 HEAD 是上游，和 merge 正好相反。
/// 没有进行中的操作（stash 撞出的冲突）时不编造另一边是谁。
pub fn side_label(state: &str, side: Side) -> &'static str {
    match (side, state) {
        (Side::Ours, "rebase") => "用上游（HEAD）的版本",
        (Side::Ours, _) => "用 HEAD 这边的版本",
        (Side::Theirs, "merge") => "用合并进来的版本",
        (Side::Theirs, "rebase") => "用正在重放的提交的版本",
        (Side::Theirs, "cherry-pick" | "cherry-pick-sequence") => "用挑过来的提交的版本",
        (Side::Theirs, "revert" | "revert-sequence") => "用撤销后的版本",
        (Side::Theirs, _) => "用另一边的版本",
    }
}

/// 取一边会覆盖工作区里的那一份。和 HEAD 相同时丢不了，不用问；不同的只在工作区里，先确认。
pub fn confirm_take(info: &ConflictInfo, side: Side, state: &str) -> Option<Confirm> {
    if info.same_as_head {
        return None;
    }
    let ok = side_label(state, side);
    let path = &info.path;
    Some(Confirm {
        title: format!("覆盖工作区里的 {path}？"),
        message: format!(
            "工作区里的 {path} 和 HEAD 那一版不同（可能是手动换过的文件）。\
             换成{}会覆盖它，并立即暂存。工作区里这一份不会保留。",
            ok.trim_start_matches('用').trim_start()
        ),
        warning: None,
        ok,
    })
}

pub fn confirm_delete(path: &str) -> Confirm {
    Confirm {
        title: format!("删除 {path}？"),
        message: "删除这个文件并立即暂存。工作区里对它的改动不会保留。\n\n\
                  如果它是改名到了别的路径，先确认新路径上有你要的内容。"
            .to_string(),
        warning: None,
        ok: "删除文件",
    }
}

/// 能不能交给外部合并工具。
pub fn can_merge(info: &ConflictInfo) -> bool {
    match info.case {
        ConflictCase::Markers | ConflictCase::NoMarkers => true,
        ConflictCase::NotTextMerged => info.reason != Some(NotTextReason::BinaryContent),
        ConflictCase::Structural | ConflictCase::DeleteModify => false,
    }
}

/// `info` 为 None：冲突信息还没读到，只说有冲突，不给任何操作。
/// `has_tool`：按配置的规则，这个文件有没有可用的合并工具。
pub fn conflict_view(info: Option<&ConflictInfo>, has_tool: bool) -> ConflictView {
    let Some(info) = info else {
        return ConflictView {
            heading: "这个文件有冲突".into(),
            body: "没有读到冲突信息。仓库再有变化时会重读。".into(),
            ..ConflictView::default()
        };
    };
    let mut view = base_view(info);
    if !has_tool && view.actions.contains(&ConflictAction::OpenMerge) {
        view.actions.retain(|a| *a != ConflictAction::OpenMerge);
        // 只有一个标题、没有任何按钮时，人不知道下一步做什么
        view.body = [
            view.body.as_str(),
            "没有可用的外部合并工具。可以在编辑器里改好再暂存，或在正式版里右键这个文件，点「编辑外部工具配置…」配一个。",
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    }
    view
}

fn base_view(info: &ConflictInfo) -> ConflictView {
    use ConflictAction::*;
    match info.case {
        ConflictCase::Structural => ConflictView {
            heading: structural(info),
            body: "应用内暂不处理这种冲突，请在命令行里解决。".into(),
            ..ConflictView::default()
        },
        ConflictCase::DeleteModify => ConflictView {
            // 不说「删除了它」：git 会把别处的改名认成这里被删除，分不出两者
            heading: if info.code == "DU" {
                "HEAD 这边没有这个文件，另一边修改了它"
            } else {
                "HEAD 这边修改了这个文件，另一边没有它"
            }
            .into(),
            body:
                "「没有它」可能是删除了，也可能是改名到了别的路径。删除前先确认这个文件还要不要。\
                   选择保留修改后的文件，或删除它。选择后立即暂存。"
                    .into(),
            actions: vec![Keep, Delete],
            ..ConflictView::default()
        },
        ConflictCase::Markers => ConflictView {
            heading: "这个文件有冲突".into(),
            actions: vec![OpenMerge],
            ..ConflictView::default()
        },
        ConflictCase::NoMarkers => ConflictView {
            heading: "未检测到冲突标记，检查后可以暂存".into(),
            show_diff: true,
            actions: vec![Stage],
            ..ConflictView::default()
        },
        ConflictCase::NotTextMerged if info.reason == Some(NotTextReason::BinaryContent) => {
            let mut actions = vec![Take(Side::Ours), Take(Side::Theirs)];
            // git 停下时工作区里就是 HEAD 那一版，这时 Stage 等于不声不响地选了 HEAD
            let body = if info.same_as_head {
                "整个文件取其中一边，立即暂存。也可以自己换好文件，这里会出现 Stage。"
            } else {
                actions.push(Stage);
                "工作区里的文件和 HEAD 那一版不同。用它就点 Stage；也可以整个取其中一边，立即暂存。"
            };
            ConflictView {
                heading: "二进制文件冲突".into(),
                body: body.into(),
                actions,
                ..ConflictView::default()
            }
        }
        ConflictCase::NotTextMerged => {
            let (heading, body) = if info.reason == Some(NotTextReason::CustomDriver) {
                (
                    format!(
                        "这个文件配置了自动合并工具 {}，但仍处于冲突状态，说明它没能完全合并",
                        info.driver.as_deref().unwrap_or_default()
                    ),
                    "文件内容不能直接当作合并结果（例如 UnityYAMLMerge 会在冲突处取对方的值），需要手动合并",
                )
            } else {
                (
                    "git 没有逐行合并这个文件（按 .gitattributes 或 git 配置），需要手动合并"
                        .to_string(),
                    "",
                )
            };
            ConflictView {
                heading,
                body: body.into(),
                show_diff: !info.same_as_head,
                // 只说事实：在工具里有意选了 HEAD 那版时也是这样，分不清，不能说「还没合并」
                same_as_head: info
                    .same_as_head
                    .then_some("工作区与 HEAD（你这边）完全相同：另一边的改动都没有进来"),
                actions: vec![OpenMerge, Stage],
            }
        }
    }
}

fn structural(info: &ConflictInfo) -> String {
    let code = &info.code;
    let regular = |s: &Option<StageInfo>| {
        s.as_ref()
            .is_none_or(|s| matches!(s.mode, 0o100_644 | 0o100_755))
    };
    match code.as_str() {
        "DD" => "结构冲突（DD）：两边都删除或改名了这个文件".into(),
        "AU" => "结构冲突（AU）：只有 HEAD 这边有这个路径（通常是改名冲突）".into(),
        "UA" => "结构冲突（UA）：只有另一边有这个路径（通常是改名冲突）".into(),
        _ if ![&info.base, &info.ours, &info.theirs]
            .into_iter()
            .all(regular) =>
        {
            format!("结构冲突（{code}）：这个路径涉及符号链接、子模块或文件与目录互换")
        }
        _ => format!("结构冲突（{code}）：工作区里这个路径已经不是普通文件"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::ConflictAction::*;
    use super::*;

    fn stage(mode: u32) -> Option<StageInfo> {
        Some(StageInfo {
            oid: "a".repeat(40),
            mode,
        })
    }

    fn info(case: ConflictCase, reason: Option<NotTextReason>, code: &str) -> ConflictInfo {
        ConflictInfo {
            path: "a.txt".into(),
            code: code.into(),
            base: stage(0o100_644),
            ours: stage(0o100_644),
            theirs: stage(0o100_644),
            case,
            reason,
            driver: None,
            same_as_head: false,
        }
    }

    fn not_text(reason: NotTextReason) -> ConflictInfo {
        info(ConflictCase::NotTextMerged, Some(reason), "UU")
    }

    fn every_case() -> Vec<ConflictInfo> {
        vec![
            info(ConflictCase::Markers, None, "UU"),
            info(ConflictCase::NoMarkers, None, "UU"),
            not_text(NotTextReason::BinaryAttr),
            not_text(NotTextReason::CustomDriver),
            not_text(NotTextReason::MergeDefault),
            not_text(NotTextReason::Lfs),
            not_text(NotTextReason::BinaryContent),
            info(ConflictCase::DeleteModify, None, "DU"),
            info(ConflictCase::DeleteModify, None, "UD"),
            info(ConflictCase::Structural, None, "AU"),
        ]
    }

    #[test]
    fn each_case_offers_only_what_can_resolve_it() {
        let actions = |i: &ConflictInfo| conflict_view(Some(i), true).actions;
        let all: Vec<_> = every_case().iter().map(actions).collect();
        let merge = vec![OpenMerge, Stage];
        assert_eq!(
            all,
            [
                vec![OpenMerge],
                vec![Stage],
                merge.clone(),
                merge.clone(),
                merge.clone(),
                merge,
                vec![Take(Side::Ours), Take(Side::Theirs), Stage],
                vec![Keep, Delete],
                vec![Keep, Delete],
                vec![],
            ]
        );
    }

    /// 工作区里还是 HEAD 那一版时，Stage 等于悄悄选了 HEAD。
    #[test]
    fn a_binary_conflict_offers_stage_only_after_the_file_was_replaced() {
        let mut i = not_text(NotTextReason::BinaryContent);
        assert!(conflict_view(Some(&i), true).actions.contains(&Stage));
        i.same_as_head = true;
        assert_eq!(
            conflict_view(Some(&i), true).actions,
            [Take(Side::Ours), Take(Side::Theirs)]
        );
    }

    #[test]
    fn a_diff_is_shown_only_when_the_file_can_be_judged_from_it() {
        let shown: Vec<bool> = every_case()
            .iter()
            .map(|i| conflict_view(Some(i), true).show_diff)
            .collect();
        assert_eq!(
            shown,
            [false, true, true, true, true, true, false, false, false, false]
        );
        let mut same = not_text(NotTextReason::BinaryAttr);
        same.same_as_head = true;
        let view = conflict_view(Some(&same), true);
        assert!(view.same_as_head.unwrap().contains("没有进来"));
        assert!(!view.show_diff);
    }

    #[test]
    fn only_these_go_to_an_external_merge_tool() {
        let ok: Vec<bool> = every_case().iter().map(can_merge).collect();
        assert_eq!(
            ok,
            [true, true, true, true, true, true, false, false, false, false]
        );
    }

    #[test]
    fn without_a_merge_tool_the_button_goes_and_the_text_says_what_to_do() {
        for i in every_case() {
            let view = conflict_view(Some(&i), false);
            assert!(!view.actions.contains(&OpenMerge));
        }
        let view = conflict_view(Some(&info(ConflictCase::Markers, None, "UU")), false);
        assert!(view.body.contains("没有可用的外部合并工具"));
        // 本来就不给合并按钮的，不提工具
        let view = conflict_view(Some(&info(ConflictCase::NoMarkers, None, "UU")), false);
        assert_eq!(view.body, "");
    }

    #[test]
    fn nothing_claims_to_be_resolved() {
        for i in every_case() {
            let view = conflict_view(Some(&i), true);
            assert!(!format!("{}{}", view.heading, view.body).contains("已解决"));
        }
    }

    #[test]
    fn unread_conflict_info_offers_nothing() {
        let view = conflict_view(None, true);
        assert!(view.actions.is_empty() && !view.show_diff);
    }

    /// git 会把别处的改名认成这里被删除，说成「删除了」会让人误删。
    #[test]
    fn a_missing_side_is_not_called_deleted() {
        for (code, heading) in [
            ("DU", "HEAD 这边没有这个文件，另一边修改了它"),
            ("UD", "HEAD 这边修改了这个文件，另一边没有它"),
        ] {
            let view = conflict_view(Some(&info(ConflictCase::DeleteModify, None, code)), true);
            assert_eq!(view.heading, heading);
            assert!(view.body.contains("改名"));
        }
        assert!(confirm_delete("a.txt").message.contains("改名"));
    }

    #[test]
    fn structural_conflicts_say_which_kind() {
        let heading = |i: &ConflictInfo| conflict_view(Some(i), true).heading;
        assert!(heading(&info(ConflictCase::Structural, None, "AU")).contains("AU"));
        let mut link = info(ConflictCase::Structural, None, "UU");
        assert!(heading(&link).contains("不是普通文件"));
        link.ours = stage(0o120_000);
        assert!(heading(&link).contains("符号链接"));
    }

    #[test]
    fn a_custom_driver_is_named() {
        let mut i = not_text(NotTextReason::CustomDriver);
        i.driver = Some("unityyamlmerge".into());
        let view = conflict_view(Some(&i), true);
        assert!(view.heading.contains("unityyamlmerge"));
        assert!(view.body.contains("取对方的值"));
    }

    /// rebase 里 stage 2 是上游，写成「我的版本」就选反了。
    #[test]
    fn sides_are_named_after_the_operation() {
        let labels = |s| (side_label(s, Side::Ours), side_label(s, Side::Theirs));
        assert_eq!(labels("merge"), ("用 HEAD 这边的版本", "用合并进来的版本"));
        assert_eq!(
            labels("rebase"),
            ("用上游（HEAD）的版本", "用正在重放的提交的版本")
        );
        assert_eq!(labels("cherry-pick").1, "用挑过来的提交的版本");
        assert_eq!(labels("cherry-pick-sequence"), labels("cherry-pick"));
        assert_eq!(labels("revert").1, "用撤销后的版本");
        assert_eq!(labels("revert-sequence"), labels("revert"));
        assert_eq!(labels("normal").1, "用另一边的版本");
    }

    #[test]
    fn taking_a_side_asks_only_when_the_file_differs_from_head() {
        let mut i = not_text(NotTextReason::BinaryContent);
        let asked = confirm_take(&i, Side::Theirs, "merge").unwrap();
        assert!(asked.title.contains("a.txt"));
        assert!(asked.message.contains("换成合并进来的版本会覆盖它"));
        assert_eq!(asked.ok, "用合并进来的版本");
        i.same_as_head = true;
        assert_eq!(confirm_take(&i, Side::Theirs, "merge"), None);
    }
}
