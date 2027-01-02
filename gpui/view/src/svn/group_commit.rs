//! 按组提交：怎么分组、默认说明、检查结果和结局怎么说。
//! 移植自 `src/engine/svnGroupCommit.ts`，每条规则的来历写在那边。

use std::collections::HashSet;

use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::svn_group_commit::{
    Blocker, GroupCandidate, GroupCommitExpect, GroupCommitOutcome, GroupCommitPreview, NotRestored,
};
use jkk_core::engine::svn_group_names::NameDependency;
use jkk_core::engine::svn_group_syntax::{SyntaxIssue, SOURCE_LUAJIT};

use super::sheet::{Pick, Said, Sheet, Style};

/// 没有 `[组名]` 前缀的提交归到这一组。
pub const UNGROUPED: &str = "";

pub const DEPENDENCY_TITLE: &str = "可能依赖别的组";
pub const ACK_LABEL: &str = "我确认没有依赖";

pub fn group_label(name: &str) -> &str {
    if name == UNGROUPED {
        "未分组"
    } else {
        name
    }
}

/// 首行的 `[组名]` 和它后面的内容。组名到第一个 `]` 为止。
fn prefix(summary: &str) -> Option<(&str, &str)> {
    let (name, rest) = summary.trim_start().strip_prefix('[')?.split_once(']')?;
    let name = name.trim();
    (!name.is_empty()).then_some((name, rest))
}

pub fn parse_group(summary: &str) -> &str {
    prefix(summary).map_or(UNGROUPED, |(name, _)| name)
}

/// 去掉 `[组名]` 之后的摘要。
pub fn strip_group(summary: &str) -> &str {
    prefix(summary).map_or(summary, |(_, rest)| rest).trim()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitGroup {
    pub name: String,
    /// 能提交的，从旧到新
    pub commits: Vec<GroupCandidate>,
    /// 仅本地的和 merge：只显示，不能选
    pub left_out: Vec<GroupCandidate>,
    /// 组里最新一个提交在候选里排第几
    latest: usize,
}

/// 最近动过的组在前，未分组排最后。没有能提交的提交的组不列。
pub fn build_groups(candidates: &[GroupCandidate]) -> Vec<CommitGroup> {
    let mut groups: Vec<CommitGroup> = Vec::new();
    for (ix, c) in candidates.iter().enumerate() {
        let name = parse_group(&c.summary);
        let at = groups
            .iter()
            .position(|g| g.name == name)
            .unwrap_or_else(|| {
                groups.push(CommitGroup {
                    name: name.to_string(),
                    commits: Vec::new(),
                    left_out: Vec::new(),
                    latest: ix,
                });
                groups.len() - 1
            });
        let group = &mut groups[at];
        group.latest = ix;
        if c.local_only || c.merge {
            group.left_out.push(c.clone());
        } else {
            group.commits.push(c.clone());
        }
    }
    groups.retain(|g| !g.commits.is_empty());
    groups.sort_by_key(|g| (g.name == UNGROUPED, std::cmp::Reverse(g.latest)));
    groups
}

/// 不能选的那一行为什么不能选。
pub fn why_left_out(c: &GroupCandidate) -> &'static str {
    if c.local_only {
        "仅本地，不参与"
    } else {
        "merge 提交，不能单独提交"
    }
}

/// 提交重放过之后编号都变了：把去掉的勾带到新的列表上。
///
/// 编号对不上的按说明认。有同名的就一起去掉：宁可少交，不能把用户去掉的又交上去。
pub fn carry_excluded(
    before: &[GroupCandidate],
    excluded: &HashSet<String>,
    now: &[GroupCandidate],
) -> HashSet<String> {
    let still = |oid: &String| now.iter().any(|c| c.oid == *oid);
    let renamed: HashSet<&str> = before
        .iter()
        .filter(|c| excluded.contains(&c.oid) && !still(&c.oid))
        .map(|c| c.summary.as_str())
        .collect();
    now.iter()
        .filter(|c| excluded.contains(&c.oid) || renamed.contains(c.summary.as_str()))
        .map(|c| c.oid.clone())
        .collect()
}

/// 与提交图一致取前 7 位。
pub fn short_oid(oid: &str) -> &str {
    oid.get(..7).unwrap_or(oid)
}

/// 默认的提交说明。一个提交用它的首行原文；多个时首行是 `[组名]`，下面每个提交一行。
pub fn default_message(group: &str, commits: &[&GroupCandidate]) -> String {
    let or_id = |text: &str, c: &GroupCandidate| {
        if text.is_empty() {
            short_oid(&c.oid).to_string()
        } else {
            text.to_string()
        }
    };
    if let [one] = commits {
        return or_id(one.summary.trim(), one);
    }
    let head = (group != UNGROUPED && !commits.is_empty()).then(|| format!("[{group}]"));
    let lines = commits
        .iter()
        .map(|c| format!("- {}", or_id(strip_group(&c.summary), c)));
    head.into_iter().chain(lines).collect::<Vec<_>>().join("\n")
}

/// 一条拦住提交的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub text: String,
    /// 涉及的文件，或语法问题
    pub lines: Vec<String>,
    /// 旁边给「先跟进」
    pub follow: bool,
}

/// 每条都说清楚该怎么办，不只说「不行」。
pub fn describe_blocker(b: &Blocker) -> Reason {
    let (text, files): (String, &[String]) = match b {
        Blocker::TextConflict { commit, files } => (
            format!(
                "提交 {} 单独放到基线上会冲突：它用到了别的组的改动，或者和别的组改了相邻的行。把相关的提交并到这一组，或者先提交另一组。",
                short_oid(commit)
            ),
            files,
        ),
        Blocker::NoChanges => ("这一组没有净改动，没有东西可提交。".into(), &[]),
        Blocker::Unsupported { files } => (
            "删除、改名、类型变化这一版还不支持（或者之后的提交删掉了它）。这些文件请用 TortoiseSVN 提交。".into(),
            files,
        ),
        Blocker::OutsideWhitelist { files } => (
            "这些文件不归 jkk 管（多半是 git add -f 加进来的），不能从这里提交到 SVN。".into(),
            files,
        ),
        Blocker::Dirty { files } => (
            "这些文件有还没提交进 git 的改动。先提交或撤销，再来。".into(),
            files,
        ),
        Blocker::BaselineBehind { files } => (
            "基线跟工作副本对不上（TortoiseSVN 刚更新或提交过，还没跟进）。先跟进，再来。".into(),
            files,
        ),
        Blocker::Stale { files } => (
            "服务器上这些文件有更新的版本（同事改过），这样提交会被 SVN 拒绝。先「SVN 更新」，再来。".into(),
            files,
        ),
        Blocker::EolRuleMissing => (
            "这个仓库还没装行尾规则，按组提交写文件、核对磁盘都依赖它。先点顶部横幅上的「重建基线」。".into(),
            &[],
        ),
        Blocker::SyntaxError { issues } => {
            return Reason {
                text: "语法：拆开后有文件解析不了：只含这一组改动的版本解析不了（分支上的完整版本没问题），多半是这一组用到了别的组补上的代码。把相关的提交并到这一组，或者先提交另一组。".into(),
                lines: issues.iter().map(describe_syntax_issue).collect(),
                follow: false,
            }
        }
    };
    Reason {
        text,
        lines: files.to_vec(),
        follow: matches!(b, Blocker::BaselineBehind { .. }),
    }
}

fn describe_syntax_issue(i: &SyntaxIssue) -> String {
    let source = if i.source == SOURCE_LUAJIT {
        "LuaJIT"
    } else {
        "tree-sitter"
    };
    format!("{} {}（{source}）", i.path, i.message)
}

pub fn describe_dependency(w: &NameDependency) -> String {
    let place = match &w.defined_by {
        Some(c) => format!("{}「{}」", short_oid(&c.oid), c.summary),
        None => format!("{} ", w.defined_in),
    };
    format!(
        "{} 第 {} 行用了 {}，它在 {place}里定义",
        w.used_in, w.used_line, w.qualified
    )
}

pub fn describe_hint(w: &NameDependency) -> String {
    format!(
        "{} 第 {} 行用了 {}（{} 里有定义），别处另有 {} 处同名",
        w.used_in, w.used_line, w.qualified, w.defined_in, w.elsewhere
    )
}

/// 语法那一层没有拦住时怎么说。没改 `.lua`、`.cs` 时为 None。
pub fn syntax_ok(p: &GroupCommitPreview) -> Option<String> {
    let broken = |b: &Blocker| matches!(b, Blocker::SyntaxError { .. });
    if p.syntax_tool == "notNeeded" || p.blockers.iter().any(broken) {
        return None;
    }
    // LuaJIT 只查 Lua，C# 文件总是 tree-sitter 查的
    let cs = |f: &str| f.to_ascii_lowercase().ends_with(".cs");
    let tool = match (p.syntax_tool.as_str(), p.files.iter().any(|f| cs(&f.path))) {
        ("luajit", true) => "LuaJIT / tree-sitter",
        ("luajit", false) => "LuaJIT",
        _ => "tree-sitter",
    };
    Some(format!(
        "✓ 语法：{} 个文件都能解析（{tool}）",
        p.syntax_checked
    ))
}

/// 现在不能提交的原因；None 是可以。
pub fn blocked(
    preview: Option<&GroupCommitPreview>,
    selected: usize,
    message: &str,
    acknowledged: bool,
) -> Option<String> {
    if selected == 0 {
        return Some("至少选一个提交".into());
    }
    let Some(p) = preview else {
        return Some("正在检查…".into());
    };
    if !p.blockers.is_empty() {
        return Some("先处理「检查」里的问题".into());
    }
    if !p.warnings.is_empty() && !acknowledged {
        return Some(format!("先确认「{DEPENDENCY_TITLE}」"));
    }
    if p.target_tree.is_none() || p.files.is_empty() {
        return Some("没有要提交的文件".into());
    }
    message
        .trim()
        .is_empty()
        .then(|| "写一句提交说明".to_string())
}

/// 交给引擎的「用户看到并同意的样子」，它在锁里重算后逐项比。先用 [`blocked`] 确认可以提交。
pub fn expect(
    commits: Vec<String>,
    p: &GroupCommitPreview,
    message: String,
    acknowledged: bool,
) -> GroupCommitExpect {
    let seen: &[NameDependency] = if acknowledged { &p.warnings } else { &[] };
    GroupCommitExpect {
        commits,
        head: p.head.clone(),
        baseline_oid: p.baseline_oid.clone(),
        target_tree: p.target_tree.clone().unwrap_or_default(),
        files: p.files.iter().map(|f| f.path.clone()).collect(),
        message,
        acknowledged: seen.iter().map(NameDependency::key).collect(),
    }
}

fn not_restored(o: &GroupCommitOutcome) -> &[NotRestored] {
    match o {
        GroupCommitOutcome::Committed { not_restored, .. }
        | GroupCommitOutcome::Rejected { not_restored, .. }
        | GroupCommitOutcome::Unknown { not_restored, .. }
        | GroupCommitOutcome::Waiting { not_restored, .. } => not_restored,
    }
}

fn needs_retry(o: &GroupCommitOutcome) -> bool {
    not_restored(o).iter().any(|n| n.retry)
}

/// 提交成了，记录也清了：该把这一组换成 SVN 上的那次提交了。
/// 有没写回的文件时记录还在，跟进会被它挡住。
pub fn should_follow(o: &GroupCommitOutcome) -> bool {
    matches!(o, GroupCommitOutcome::Committed { .. }) && !needs_retry(o)
}

const RETRY_HINT: &str = "有的文件没能写回磁盘（被别的程序占用或只读），记录留着。关掉占用它们的程序后，点顶部横幅上的「恢复」再写。";

/// 一次按组提交或恢复的结局。
pub fn result(o: &GroupCommitOutcome) -> Said {
    let retry = needs_retry(o);
    let (title, detail, svn) = match o {
        GroupCommitOutcome::Committed { rev, files, .. } => (
            format!("已提交 r{rev}（{} 个文件）", files.len()),
            if retry {
                format!("{RETRY_HINT}写完之后才会跟进。")
            } else {
                "别的组的改动已经写回磁盘。".to_string()
            },
            None,
        ),
        GroupCommitOutcome::Rejected { message, .. } => (
            "SVN 拒绝了这次提交".to_string(),
            if retry {
                format!("分支上什么都没变，新增文件的登记撤掉了。{RETRY_HINT}")
            } else {
                "磁盘已恢复原样，新增文件的登记也撤掉了，分支上什么都没变。".to_string()
            },
            Some(message),
        ),
        GroupCommitOutcome::Unknown { message, .. } => (
            "拿不准这次提交有没有到服务器".to_string(),
            format!(
                "{}记录留着。等网络恢复后点顶部横幅上的「恢复」：它会去服务器上查，交上去了就补完收尾，没交上去就当没发生过；没写回的文件也会再写一次。",
                if retry {
                    "有的文件没能写回磁盘（被别的程序占用或只读），"
                } else {
                    "磁盘已恢复原样，"
                }
            ),
            Some(message),
        ),
        GroupCommitOutcome::Waiting { rev, .. } => (
            match rev {
                None => "工作副本还锁着，先没动磁盘".to_string(),
                Some(rev) => format!("已提交 r{rev}，但工作副本还锁着"),
            },
            format!(
                "上一次的 svn commit 可能还在后台跑（程序崩溃时它不会跟着退出）。这时写磁盘，{}，所以什么都没动，记录留着。等一会儿再点顶部横幅上的「恢复」；确认没有 svn 在跑时，先用 TortoiseSVN 对工作副本做 Clean up。",
                if rev.is_none() {
                    "正在发送的文件可能带上别的组的改动"
                } else {
                    "svn 收尾时可能把文件又换回去"
                }
            ),
            None,
        ),
    };
    let left = not_restored(o);
    let mut sheet = Sheet::new(title.clone());
    sheet.text(&detail);
    if let Some(message) = svn {
        sheet.gap().add(Style::Heading, "SVN 的原话");
        sheet.add(Style::Mono, message);
    }
    list(
        &mut sheet,
        left.iter().filter(|n| n.retry),
        "这些文件没能写回",
        "磁盘上现在还是只含这一组改动的版本，别在这时提交它们；完整的内容在分支上。",
    );
    list(
        &mut sheet,
        left.iter().filter(|n| !n.retry),
        "这些文件提交期间被改过，没有写回",
        "它们完整的内容在分支上；磁盘上现在是别的程序改过的版本，请对比之后自己决定留哪一份。",
    );
    if let GroupCommitOutcome::Committed { files, .. } = o {
        sheet.gap().add(Style::Heading, "提交了这些文件");
        files.iter().for_each(|f| {
            sheet.add(Style::Mono, f);
        });
    }
    Said {
        attention: !should_follow(o) || !left.is_empty(),
        title,
        summary: detail,
        sheet: Some(sheet),
    }
}

/// 提交完接着跟进也做完了：两件事合成一条说。
pub fn with_follow(said: Said, after: Said) -> Said {
    let title = format!("{}，{}", said.title, after.title);
    let mut sheet = said.sheet.unwrap_or_default();
    sheet.title.clone_from(&title);
    if let Some(more) = after.sheet {
        sheet.gap().add(Style::Heading, &after.title);
        sheet.lines.extend(more.lines);
        sheet.ask_user = more.ask_user;
    }
    Said {
        attention: said.attention || after.attention,
        title,
        summary: if said.attention {
            said.summary
        } else {
            after.summary
        },
        sheet: Some(sheet),
    }
}

fn list<'a>(
    sheet: &mut Sheet,
    files: impl Iterator<Item = &'a NotRestored>,
    title: &str,
    note: &str,
) {
    let mut files = files.peekable();
    if files.peek().is_none() {
        return;
    }
    sheet.gap().add(Style::Bad, title);
    sheet.add(Style::Dim, note);
    for n in files {
        // 跟进换掉了 HEAD，但完整内容和提交前的一样，对比的仍是同一份
        let target = DiffTarget::Worktree {
            from: "HEAD".into(),
            file: n.path.clone(),
        };
        sheet
            .add(Style::Mono, &format!("{}：{}", n.path, n.reason))
            .pick(vec![Pick::Compare(target)]);
    }
}

#[cfg(test)]
#[path = "group_commit_tests.rs"]
mod tests;
