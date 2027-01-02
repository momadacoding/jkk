//! 纳入更多扩展名：解析输入、预览怎么说、什么时候不能做。移植自 `src/engine/svnExtensions.ts`。

use jkk_core::engine::svn_extend::{AppendReport, ExtensionsPreview};
use jkk_core::engine::svn_sync::SyncVerdict;

use super::audit::{held, HELD};
use super::baseline::{eol_comes_first, rebuilt};
use super::sheet::Said;
use super::{Facts, Sync};

/// 把输入拆成扩展名。没写句点的补上，`*.md` 当成 `.md`，大小写不同的重复只留第一个。
/// 单独的 `*` 和全角字符原样交给引擎，由它说为什么不收。
pub fn parse_input(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let parts = text.split(|c: char| c.is_whitespace() || ",，、;；".contains(c));
    for raw in parts.filter(|p| !p.is_empty()) {
        let raw = if raw.starts_with("*.") {
            raw.get(1..).unwrap_or(raw)
        } else {
            raw
        };
        let e = if raw == "*" || raw.starts_with('.') {
            raw.to_string()
        } else {
            format!(".{raw}")
        };
        if !out.iter().any(|o| o.to_lowercase() == e.to_lowercase()) {
            out.push(e);
        }
    }
    out
}

/// 会纳入什么，一条一段。
pub fn preview_lines(p: &ExtensionsPreview) -> Vec<String> {
    let exts = p.added.join("、");
    if p.files == 0 {
        return vec![format!(
            "白名单目录里现在没有扩展名为 {exts} 的文件。纳入之后，新建的这类文件会出现在「本地改动」里。"
        )];
    }
    let mut lines = vec![format!(
        "会纳入 {} 个文件（白名单目录里扩展名为 {exts} 的）。",
        p.files
    )];
    if p.modified.total > 0 {
        lines.push(format!(
            "其中 {} 个你本地改过：纳入后出现在「本地改动」里。",
            p.modified.total
        ));
    }
    if p.svn_added.total > 0 {
        lines.push(format!(
            "{} 个已 svn add 还没提交：纳入后显示成新文件。",
            p.svn_added.total
        ));
    }
    if p.unversioned > 0 {
        lines.push(format!(
            "{} 个不在 SVN 里：纳入后显示成新文件，svn:ignore 对 git 不起作用。",
            p.unversioned
        ));
    }
    lines
}

/// 挡住纳入的 SVN 状态。认不出的原样显示。
pub fn blocking_label(status: &str) -> &str {
    match status {
        "deleted" => "已删除",
        "missing" => "丢失",
        "replaced" => "已替换",
        "conflicted" => "冲突",
        "obstructed" => "被占用",
        "incomplete" => "没更新完",
        other => other,
    }
}

/// 现在不能纳入的原因。纳入要重建基线再跟进，引擎也会拒绝；先说，免得填完才知道。
pub fn extend_blocked(facts: &Facts) -> Option<&'static str> {
    if facts.sync != Sync::Idle {
        return Some("同步还没结束或没有收尾，先处理顶部的横幅");
    }
    if facts.baseline_missing && facts.status.is_none() {
        return Some("基线分支 svn/base 不见了，先用顶部横幅重建基线");
    }
    if eol_comes_first(facts) {
        return Some("基线是在旧的行尾设置下录的，先按顶部横幅重建");
    }
    // 还没有结论时让引擎现场判断
    let status = facts.status.as_ref()?;
    if held(facts).is_some() {
        return Some(HELD);
    }
    if status.verdict != SyncVerdict::InSync {
        return Some("工作副本和基线还没对齐，先处理顶部的横幅");
    }
    status
        .head_behind_base
        .then_some("当前分支落后基线，先点顶部横幅的「跟进」")
}

/// 纳入做完了。跟进的结果由调用方接在后面。
pub fn appended(r: &AppendReport) -> Said {
    let mut said = rebuilt(&r.rebuild);
    said.title = format!("已纳入 {}", r.added.join("、"));
    if let Some(sheet) = &mut said.sheet {
        sheet.title.clone_from(&said.title);
        sheet
            .gap()
            .text(&format!("现在的扩展名清单：{}", r.extensions.join("、")));
    }
    said
}

#[cfg(test)]
#[path = "extensions_tests.rs"]
mod tests;
