//! 体检、重建基线、换行符迁移：什么时候能做，做之前问什么，做完怎么说。
//! 移植自 `src/engine/svnMismatch.ts`，和 `svnSync.ts` 里重建、迁移那几条。

use std::collections::HashSet;

use jkk_core::engine::svn_externals::PinnedExternal;
use jkk_core::engine::svn_health::Health;
use jkk_core::engine::svn_init::RebuildReport;
use jkk_core::engine::svn_mismatch::BaselineMismatch;
use jkk_core::engine::svn_sync::SyncVerdict;

use super::audit::{held, HELD};
use super::health::{describe_health, Tone as HealthTone};
use super::sheet::{Said, Sheet, Style};
use super::{Action, Banner, Facts, Sync, Tone};
use crate::changes::confirm::Confirm;
use crate::refs::merge_risk::DriverNote;

/// 换行符迁移的横幅该不该挂。被钉回旧 revision 时不挂：迁移就是重建，会把旧内容录成新的。
pub(super) fn eol_comes_first(facts: &Facts) -> bool {
    let status = facts.status.as_ref();
    let pinned = status.is_some_and(|s| matches!(s.verdict, SyncVerdict::PinnedReset { .. }));
    facts.old_eol && !pinned
}

/// 现在能不能查「git 说改了、SVN 说没改」的文件。
///
/// 基线和工作副本对得上、分支也跟上了才查：刚更新下来还没跟进的文件是同一个样子，
/// 会被误报成基线记错了。
pub fn mismatch_applies(facts: &Facts) -> bool {
    let settled = facts
        .status
        .as_ref()
        .is_some_and(|s| s.verdict == SyncVerdict::InSync && !s.head_behind_base);
    settled && facts.sync == Sync::Idle && !eol_comes_first(facts)
}

pub(super) fn mismatch_banner(m: &BaselineMismatch) -> Banner {
    let count = if m.truncated {
        format!("至少 {}", m.total)
    } else {
        m.total.to_string()
    };
    let more = if m.total > m.files.len() {
        format!("（下面只列出前 {} 个）", m.files.len())
    } else {
        String::new()
    };
    let mut b = Banner::new(
        Tone::Warn,
        format!("有 {count} 个文件，jkk 记的 SVN 内容可能不对"),
        "点「体检」和服务器核对",
        format!("TortoiseSVN 显示这些文件没有修改，你的分支提交也没碰过它们，但 jkk 的「本地改动」里有{more}。体检会拿基线和 SVN 服务器逐个核对；确认基线记错了，可以就地重建。"),
    )
    .with(Action::Check, "体检");
    b.files.clone_from(&m.files);
    b
}

/// 体检之后，横幅上那组文件是不是都核对过、没问题。没核对到的不算：记成没问题就再也不提醒了。
pub fn cleared(health: &Health, shown: &[String]) -> bool {
    let Health::Verified { unverified, .. } = health else {
        return false;
    };
    let skipped: HashSet<&String> = unverified.iter().collect();
    !shown.is_empty() && !shown.iter().any(|p| skipped.contains(p))
}

/// 现在不该手动体检的原因。
///
/// 回退、钉住不拦：那两条横幅上自己就有「体检」。
pub fn check_blocked(facts: &Facts) -> Option<&'static str> {
    if facts.sync != Sync::Idle {
        return Some("同步还没结束或没有收尾，先处理顶部的横幅");
    }
    if facts.baseline_missing && facts.status.is_none() {
        return Some("基线分支 svn/base 不见了，先用顶部横幅重建基线");
    }
    if eol_comes_first(facts) {
        return Some("基线是在旧的行尾设置下录的，先按顶部横幅重建，体检的结论才可信");
    }
    if held(facts).is_some() {
        return Some(HELD);
    }
    let verdict = facts.status.as_ref().map(|s| &s.verdict);
    // 用旧基线去比，新内容必然被报成「不符」
    matches!(verdict, Some(SyncVerdict::ExternallyAdvanced { .. }))
        .then_some("SVN 侧有新内容，先点顶部横幅的「跟进」（跟进本身就会体检）")
}

/// 体检说「不符」，其实是工作副本换了版本：拿它比原来的基线必然对不上，不是基线记错了。
pub fn not_the_baseline(verdict: &SyncVerdict) -> Option<&'static str> {
    match verdict {
        SyncVerdict::ExternallyAdvanced { .. } => Some(
            "SVN 侧有新内容还没跟进，和原来的基线对不上是正常的。先点顶部横幅的「跟进」，跟进时会顺带体检。",
        ),
        SyncVerdict::PinnedReset { .. } => Some(PINNED),
        SyncVerdict::WcLocked { .. } => {
            Some("SVN 正在更新这个工作副本，这次的结论不作数。等它做完再体检一次。")
        }
        _ => None,
    }
}

const PINNED: &str = "有目录被 svn:externals 拽回了固定的旧版本，和基线对不上是正常的，这时重建会把旧内容录成新的基线。先按顶部横幅上的命令把那个目录更新回来。";

/// 这时重建会录错。
pub fn rebuild_refused(verdict: &SyncVerdict) -> Option<&'static str> {
    matches!(verdict, SyncVerdict::PinnedReset { .. }).then_some(PINNED)
}

/// `missing`：基线已经不见了，没有旧的可以找回。
pub fn ask_rebuild(missing: bool) -> Confirm {
    Confirm {
        title: "重建基线".to_string(),
        message: "按工作副本现在所在版本的服务器内容，重新录一条基线。\n\n工作目录里的文件一个都不改，你的分支也不动，要不要跟进新基线由你之后决定。没提交到 SVN 的改动不影响重建：那些文件按服务器上的版本录进基线，磁盘上的改动原样保留。".to_string(),
        warning: (!missing)
            .then(|| "svn/base 会指向新的一条，旧的只能从 reflog 里找回来。".to_string()),
        ok: "重建",
    }
}

pub fn ask_migrate() -> Confirm {
    Confirm {
        title: "重建基线以对齐行尾".to_string(),
        message: "这个仓库建库时还没有关掉 git 的行尾转换，基线里记的内容与磁盘上的字节对不上。不处理的话，文件会在被编辑或更新之后一个一个地无故显示成「已修改」。\n\n工作目录里的文件一个都不会动。工作分支和暂存区会跟着新基线前移一笔：它们本来就停在基线上，不一起搬，每个文本文件都会立刻显示成「已修改」。".to_string(),
        warning: Some(".git/info/attributes 改由 jkk 接管：原有内容备份成同目录的 attributes.bak，其中的规则从此不再生效。".to_string()),
        ok: "重建",
    }
}

/// 重建完了怎么说。
pub fn rebuilt(r: &RebuildReport) -> Said {
    let note = describe_health(&r.health);
    let newer = if r.base.newer > 0 {
        format!("，另有 {} 个文件在更新的版本上", r.base.newer)
    } else {
        String::new()
    };
    let attention = note.tone != HealthTone::Good;
    let mut sheet = Sheet::new("基线已重建");
    sheet.text(&format!("新基线录在 r{}{newer}。", r.node_rev));
    sheet.text("工作目录里的文件没有改动。").gap();
    let style = if attention { Style::Bad } else { Style::Good };
    sheet.add(style, &note.title).text(&note.detail);
    if !r.old_baseline.is_empty() {
        sheet.gap().add(Style::Dim, "旧基线（要找回时用）：");
        sheet.add(Style::Mono, &r.old_baseline);
    }
    Said {
        attention,
        title: format!("基线已重建（r{}）", r.node_rev),
        summary: format!("工作目录没有改动。{}", note.title),
        sheet: Some(sheet),
    }
}

#[cfg(test)]
#[path = "baseline_tests.rs"]
mod tests;

/// 有目录被钉在旧版本：一直挂着的提醒，不只在初始化时说一次。
pub fn pinned_note(pinned: &[PinnedExternal]) -> Option<DriverNote> {
    let first = pinned.first()?;
    let which = match pinned.len() {
        1 => first.local_path.clone(),
        n => format!("{} 等 {n} 个目录", first.local_path),
    };
    Some(DriverNote {
        title: format!("{which} 被 svn:externals 钉在旧版本，jkk 还不能更新这个仓库"),
        detail: super::setup::pinned_risk(pinned),
        example: None,
        severe: false,
    })
}
