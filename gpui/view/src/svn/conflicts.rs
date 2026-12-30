//! SVN 更新时，git 不管的文件撞上的冲突：列出来，能在这里解决的给按钮。
//! 移植自 `src/engine/svnConflicts.ts`。

use jkk_core::engine::svn_conflict::{ResolveChoice, SvnConflict};

use super::sheet::{Pick, Sheet, Style};
use crate::changes::confirm::Confirm;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Choose(ResolveChoice),
    /// 打开外部合并工具
    Merge,
}

/// 对一处冲突做什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolve {
    pub conflict: SvnConflict,
    pub how: How,
}

impl Resolve {
    pub fn label(&self) -> &'static str {
        match self.how {
            How::Choose(ResolveChoice::Mine) => "用我的",
            How::Choose(ResolveChoice::Theirs) => "用服务器的",
            How::Choose(ResolveChoice::Merged) => "标记已解决",
            How::Merge => "用外部工具合并",
        }
    }

    /// 会丢掉一边的改动时先问。
    pub fn ask(&self) -> Option<Confirm> {
        let c = &self.conflict;
        let what = match (c.text, c.props) {
            (true, true) => "内容和属性",
            (false, true) => "属性",
            _ => "内容",
        };
        let warning = match self.how {
            How::Merge => return None,
            How::Choose(ResolveChoice::Merged) if !c.props => return None,
            How::Choose(ResolveChoice::Merged) => "内容用你在外部工具里保存的结果；属性冲突一并按你本地的值解决，服务器这次的属性改动丢掉。不能撤销。".to_string(),
            How::Choose(ResolveChoice::Mine) => {
                format!("整个文件的{what}用你更新前的版本，服务器这次的改动丢掉。不能撤销。")
            }
            How::Choose(ResolveChoice::Theirs) => {
                format!("整个文件的{what}换成服务器的版本，你本地的改动丢掉。不能撤销。")
            }
        };
        Some(Confirm {
            title: format!("{}？", self.label()),
            message: c.path.clone(),
            warning: Some(warning),
            ok: self.label(),
        })
    }
}

/// 引擎因为冲突没做成。这时要把冲突列出来。
pub fn is_conflict_code(code: &str) -> bool {
    matches!(
        code,
        "sync_in_update_conflict" | "sync_in_svn_conflicted" | "svn_preflight_conflicted"
    )
}

pub(super) fn kind(c: &SvnConflict) -> String {
    if c.tree {
        return "树冲突".to_string();
    }
    if c.dir {
        return if c.props {
            "目录属性冲突"
        } else {
            "目录冲突"
        }
        .to_string();
    }
    let what = match (c.text, c.props) {
        (true, true) => "内容和属性都冲突",
        (false, true) => "属性冲突",
        _ => "内容冲突",
    };
    if c.git_managed {
        format!("{what}（git 管的文件）")
    } else {
        what.to_string()
    }
}

/// 树冲突在 TortoiseSVN 里该怎么选。
pub(super) fn tree_note(c: &SvnConflict) -> Option<String> {
    let d = c.tree_detail.as_ref().filter(|_| c.tree)?;
    let dir = d.kind == "dir";
    let it = if dir { "目录" } else { "文件" };
    Some(match (d.reason.as_str(), d.action.as_str()) {
        ("edit", "delete") => format!(
            "服务器删了（或移走了）这个{it}，你本地改过{}。在 TortoiseSVN 里处理：不要你的改动就接受删除；要留着就保留本地，之后在 TortoiseSVN 里提交会把它加回服务器。",
            if dir { "里面的文件" } else { "" }
        ),
        ("delete" | "missing", "edit") => format!(
            "你本地删了这个{it}，服务器改过它。在 TortoiseSVN 里选保留删除，或者恢复服务器的版本。"
        ),
        ("unversioned" | "obstruction", "add") => format!(
            "服务器新加的{it}和你本地一个没加入 SVN 的同名{it}撞了。先把本地那份挪走，再在 TortoiseSVN 里解决。"
        ),
        ("edit", "replace") => format!(
            "服务器把这个{it}删了又新加了一份，你本地改过。在 TortoiseSVN 里选用服务器的新{it}，或保留你的。"
        ),
        (reason, action) => format!(
            "树冲突（local {0} {reason}, incoming {0} {action} upon {1}），请在 TortoiseSVN 里处理。",
            d.kind, d.operation
        ),
    })
}

pub fn conflict_sheet(conflicts: &[SvnConflict]) -> Sheet {
    let mut sheet = Sheet::new("SVN 冲突");
    let (here, tortoise): (Vec<_>, Vec<_>) = conflicts.iter().partition(|c| c.resolvable);
    if !here.is_empty() {
        sheet.text("这些文件 git 不管，SVN 更新时与服务器的版本冲突了。解决之后才能再「更新」。");
        for c in here {
            let mut ways = vec![
                How::Choose(ResolveChoice::Mine),
                How::Choose(ResolveChoice::Theirs),
            ];
            if c.mergeable {
                ways.extend([How::Merge, How::Choose(ResolveChoice::Merged)]);
            }
            let picks = ways.into_iter().map(|how| {
                Pick::Resolve(Resolve {
                    conflict: c.clone(),
                    how,
                })
            });
            sheet
                .gap()
                .add(Style::Mono, &c.path)
                .pick(picks.collect())
                .add(Style::Dim, &kind(c));
        }
    }
    if !tortoise.is_empty() {
        if !sheet.lines.is_empty() {
            sheet.gap();
        }
        sheet.text(&format!(
            "下面 {} 处要在 TortoiseSVN 里解决（Resolve），处理之前不能再「更新」：",
            tortoise.len()
        ));
        for c in tortoise {
            sheet
                .gap()
                .add(Style::Mono, &c.path)
                .add(Style::Dim, &tree_note(c).unwrap_or_else(|| kind(c)));
        }
    }
    if conflicts.iter().any(|c| c.text) {
        sheet.gap().add(
            Style::Dim,
            "Unity 开着时，带冲突标记的文本文件（.prefab、.unity 等）导入会报错，解决后会恢复。",
        );
    }
    sheet
}
