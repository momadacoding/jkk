//! 文件历史与 Blame 的纯逻辑。移植自 `src/engine/fileHistory.ts`（测试对应 `tests/vitest/fileHistory.test.ts`）。
//!
//! SVN 的部分没有移植：基线下面逐条的 SVN 提交、Blame 里的 SVN 出处，都等阶段 4。

use std::collections::{HashMap, HashSet};

use crate::graph::svn::SvnNode;

use jkk_core::engine::conflicts::ConflictInfo;
use jkk_core::engine::diff::StatusData;
use jkk_core::engine::file_history::{BlameCommit, BlameLine, DeliveredState, FileHistoryEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    History,
    Blame,
}

/// 看哪一版的 Blame。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameRev {
    /// None 是工作区
    pub rev: Option<String>,
    /// 那一版里的路径，改名前后不同
    pub path: String,
}

/// 打开一个文件的历史时带的东西。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// 打开时的路径（最新那一侧）
    pub path: String,
    /// `git log` 的起点，取并集
    pub revs: Vec<String>,
    /// 打开时选中的提交，前面的不在历史里就看后面的；空的是第一条
    pub focus: Vec<String>,
    pub blame: BlameRev,
    pub tab: Tab,
}

impl Target {
    pub fn on(mut self, tab: Tab) -> Self {
        self.tab = tab;
        self
    }
}

/// 完整的提交号：SHA-1 是 40 位，SHA-256 仓库是 64 位。
fn is_full_oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 工作区里还没提交的行，git 归到全 0 的提交号上。
pub fn is_uncommitted(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b == b'0')
}

fn short(id: &str) -> String {
    id.chars().take(7).collect()
}

/// 从某个提交里的文件打开。起点是 HEAD 加这个提交：只从 HEAD 走，别的分支上的提交打开会是空的；
/// 只从这个提交走，又看不到它之后的改动。
///
/// `deleted`：这个提交删掉了它，那一版里没有这个文件，Blame 看父提交里的。
pub fn target_for_commit(path: &str, commit: &str, deleted: bool) -> Target {
    let mut target = target_for_workdir(path, false);
    if is_full_oid(commit) {
        target.revs.push(commit.to_string());
        target.focus = vec![commit.to_string()];
        target.blame.rev = Some(format!("{commit}{}", if deleted { "^" } else { "" }));
    }
    target
}

/// 从一个 SVN revision 打开：按本机记下的基线算。删掉的文件，Blame 看前一个 revision 的。
pub fn target_for_svn(path: &str, node: &SvnNode, deleted: bool) -> Target {
    let own = node.baseline.as_deref().unwrap_or_default();
    let mut target = target_for_commit(path, own, deleted);
    if !target.focus.is_empty() {
        target.focus.clone_from(&node.contents);
    }
    // `基线^` 不一定是前一个 revision：交付录的基线以交付的提交为父
    if let Some(before) = node
        .diff_base
        .as_ref()
        .filter(|b| deleted && is_full_oid(b))
    {
        target.blame.rev = Some(before.clone());
    }
    target
}

/// 从本地改动打开。`in_worktree`：工作区里还有它，Blame 就看工作区；没有了退回 HEAD 那一版。
pub fn target_for_workdir(path: &str, in_worktree: bool) -> Target {
    Target {
        path: path.to_string(),
        revs: vec!["HEAD".to_string()],
        focus: Vec::new(),
        blame: BlameRev {
            rev: (!in_worktree).then(|| "HEAD".to_string()),
            path: path.to_string(),
        },
        tab: Tab::History,
    }
}

/// 本地改动里的一个文件能不能看历史。不能时返回原因。
///
/// 两个区一起看，不只看点的那个区：同一个文件可能两边各有一条。
/// - HEAD 里有没有它：暂存区里有它就按暂存区那条判（`git rm --cached` 之后暂存区是删除、工作区是未跟踪，
///   HEAD 里照样有）；否则按工作区那条。冲突文件看 `ours`，还没读到时先放行。
/// - 工作区里有没有它：工作区那条是删除，或只有暂存区一条删除，就没有。
pub fn target_for_change(
    path: &str,
    status: &StatusData,
    conflicts: Option<&[ConflictInfo]>,
) -> Result<Target, &'static str> {
    let find = |list: &[jkk_core::engine::diff::FileChange]| {
        let hit = list.iter().find(|f| f.path == path);
        hit.map(|f| f.status.clone())
    };
    let (staged, unstaged) = (find(&status.staged), find(&status.unstaged));
    let in_head = match (staged.as_deref(), unstaged.as_deref()) {
        (Some(s), _) => !matches!(s, "added" | "renamed" | "copied"),
        (None, Some("conflicted")) => conflicts
            .and_then(|all| all.iter().find(|c| c.path == path))
            .is_none_or(|c| c.ours.is_some()),
        (None, s) => s != Some("added"),
    };
    if !in_head {
        return Err("新文件还没有历史");
    }
    let there = unstaged.or(staged).as_deref() != Some("deleted");
    Ok(target_for_workdir(path, there))
}

/// 一开始选中哪条：要看的提交里头一个在列表里的，都不在就第一条。
pub fn initial_entry<'a>(
    entries: &'a [FileHistoryEntry],
    focus: &[String],
) -> Option<&'a FileHistoryEntry> {
    let mut hits = focus
        .iter()
        .filter_map(|id| entries.iter().find(|e| &e.id == id));
    hits.next().or(entries.first())
}

/// 历史里某一条该 Blame 哪一版。删除的那一条里没有这个文件，看父提交里的。
pub fn blame_for_entry(entry: &FileHistoryEntry) -> Option<BlameRev> {
    let rev = if entry.status == "deleted" {
        entry.parents.first()?
    } else {
        &entry.id
    };
    Some(BlameRev {
        rev: Some(rev.clone()),
        path: entry.path.clone(),
    })
}

/// 这次改动之前的那一版；这个文件就是在那次加进来的话没有。
pub fn previous(info: Option<&BlameCommit>) -> Option<BlameRev> {
    let before = info?.previous.as_ref()?;
    Some(BlameRev {
        rev: Some(before.commit.clone()),
        path: before.path.clone(),
    })
}

/// 每一行是不是一段的开头：同一个提交连着的行是一段，只在第一行写是谁改的。
pub fn block_starts(lines: &[BlameLine]) -> Vec<bool> {
    let mut last = None;
    lines
        .iter()
        .map(|line| last.replace(&line.commit) != Some(&line.commit))
        .collect()
}

/// 每个提交有多新，0 最旧，1 最新，左边的色条按它深浅。
///
/// 按先后排名，不按时间长短：十年的仓库按时间算，近两年的全挤成一个颜色。没提交的算最新。
pub fn heat(commits: &HashMap<String, BlameCommit>) -> HashMap<String, f32> {
    let done = || commits.iter().filter(|(id, _)| !is_uncommitted(id));
    let mut times: Vec<i64> = done()
        .map(|(_, c)| c.time)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    times.sort_unstable();
    let ranks = times.len() + usize::from(done().count() < commits.len());
    commits
        .iter()
        .map(|(id, c)| {
            let rank = match times.binary_search(&c.time) {
                Ok(rank) if !is_uncommitted(id) && ranks > 1 => rank as f32 / (ranks - 1) as f32,
                _ => 1.,
            };
            (id.clone(), rank)
        })
        .collect()
}

/// 现在 Blame 的是哪一版。
pub fn describe(rev: &BlameRev, entries: &[FileHistoryEntry]) -> String {
    let Some(rev) = rev.rev.as_deref() else {
        return "工作区（含未提交的改动）".to_string();
    };
    if let Some(id) = rev.strip_suffix('^').filter(|id| is_full_oid(id)) {
        return format!("{} 之前的版本", short(id));
    }
    if !is_full_oid(rev) {
        return rev.to_string();
    }
    match entries.iter().find(|e| e.id == rev) {
        Some(e) => format!("{} {}", short(rev), e.subject),
        None => short(rev),
    }
}

/// SVN 混合仓库里，这个提交交付了没有。
pub fn delivered_label(state: Option<&DeliveredState>) -> Option<String> {
    Some(match state? {
        DeliveredState::Undelivered => "未交付".to_string(),
        DeliveredState::Delivered { rev } => format!("已交付 r{rev}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jkk_core::engine::diff::FileChange;
    use jkk_core::engine::file_history::BlamePrevious;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const NONE: &str = "0000000000000000000000000000000000000000";

    #[test]
    fn a_revision_opens_at_its_baseline() {
        let node = |base: Option<&str>| SvnNode {
            baseline: Some(A.into()),
            contents: vec![A.into(), NONE.into()],
            diff_base: base.map(str::to_string),
            ..SvnNode::default()
        };
        let there = target_for_svn("a.txt", &node(Some(B)), false);
        // 基线自己可能什么都没改，不在文件历史里：接着找它带进来的提交
        assert_eq!(there.focus, [A, NONE]);
        assert_eq!(there.blame.rev.as_deref(), Some(A));
        // 交付录的基线，`^` 是交付的提交，里面同样没有这个文件了
        let gone = target_for_svn("a.txt", &node(Some(B)), true);
        assert_eq!(gone.blame.rev.as_deref(), Some(B));
        let unknown = target_for_svn("a.txt", &SvnNode::default(), false);
        assert_eq!(unknown.revs, ["HEAD"]);
    }

    fn entry(id: &str, status: &str, parents: &[&str]) -> FileHistoryEntry {
        FileHistoryEntry {
            id: id.into(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            author: "A".into(),
            time: 1,
            subject: "改名".into(),
            path: "old.txt".into(),
            old_path: None,
            status: status.into(),
            svn: None,
        }
    }

    fn commit(time: i64) -> BlameCommit {
        BlameCommit {
            author: "A".into(),
            time,
            summary: "s".into(),
            previous: None,
            baseline: None,
            delivered: None,
        }
    }

    fn status(staged: &[(&str, &str)], unstaged: &[(&str, &str)]) -> StatusData {
        let list = |items: &[(&str, &str)]| {
            let one = |(path, status): &(&str, &str)| FileChange {
                path: path.to_string(),
                status: status.to_string(),
                additions: 0,
                deletions: 0,
            };
            items.iter().map(one).collect()
        };
        StatusData {
            staged: list(staged),
            unstaged: list(unstaged),
        }
    }

    #[test]
    fn from_a_commit_both_it_and_head_are_starting_points() {
        let t = target_for_commit("a.txt", A, false);
        assert_eq!(t.revs, ["HEAD", A]);
        assert_eq!(t.focus, [A]);
        assert_eq!(t.blame.rev.as_deref(), Some(A));
        // 这个提交里已经没有它了
        let gone = target_for_commit("a.txt", A, true);
        assert_eq!(gone.blame.rev, Some(format!("{A}^")));
        // 不是 git 提交：只能从 HEAD 看
        let svn = target_for_commit("a.txt", "svn:12", false);
        assert_eq!((svn.revs.len(), svn.focus.len()), (1, 0));
        assert_eq!(svn.blame.rev.as_deref(), Some("HEAD"));
    }

    #[test]
    fn a_changed_file_looks_at_both_sections() {
        let rev = |staged: &[(&str, &str)], unstaged: &[(&str, &str)]| {
            target_for_change("a", &status(staged, unstaged), None).map(|t| t.blame.rev)
        };
        let head = Ok(Some("HEAD".to_string()));
        let new = Err("新文件还没有历史");
        assert_eq!(rev(&[], &[("a", "modified")]), Ok(None));
        assert_eq!(rev(&[], &[("a", "added")]), new);
        assert_eq!(rev(&[("a", "renamed")], &[("a", "modified")]), new);
        assert_eq!(rev(&[], &[("a", "deleted")]), head);
        assert_eq!(rev(&[("a", "deleted")], &[]), head);
        // `git rm --cached`：HEAD 里有，工作区里也还在
        assert_eq!(rev(&[("a", "deleted")], &[("a", "added")]), Ok(None));
        // 没有改动的文件，从命令窗口选的
        assert_eq!(rev(&[], &[]), Ok(None));
        assert_eq!(rev(&[], &[("a", "conflicted")]), Ok(None));
    }

    #[test]
    fn blame_of_a_deletion_is_the_version_before_it() {
        let rev = |e: &FileHistoryEntry| blame_for_entry(e).and_then(|r| r.rev);
        assert_eq!(rev(&entry(A, "modified", &[B])).as_deref(), Some(A));
        assert_eq!(rev(&entry(A, "deleted", &[B])).as_deref(), Some(B));
        assert_eq!(rev(&entry(A, "deleted", &[])), None);
    }

    #[test]
    fn the_wanted_commit_is_selected_when_it_is_listed() {
        let list = [entry(A, "modified", &[]), entry(B, "added", &[])];
        let id = |focus: &[&str]| {
            let focus: Vec<String> = focus.iter().map(|f| f.to_string()).collect();
            initial_entry(&list, &focus).map(|e| e.id.clone())
        };
        assert_eq!(id(&[B]).as_deref(), Some(B));
        assert_eq!(id(&["gone", B]).as_deref(), Some(B));
        assert_eq!(id(&["gone"]).as_deref(), Some(A));
        assert_eq!(id(&[]).as_deref(), Some(A));
        assert!(initial_entry(&[], &[]).is_none());
    }

    #[test]
    fn neighbouring_lines_of_one_commit_are_one_block() {
        let line = |commit: &str| BlameLine {
            commit: commit.into(),
            orig_line: 1,
            final_line: 1,
            orig_path: "a".into(),
            content: String::new(),
        };
        let lines = [line(A), line(A), line(B), line(A)];
        assert_eq!(block_starts(&lines), [true, false, true, true]);
    }

    #[test]
    fn heat_goes_by_order_not_by_distance() {
        let c = "cccccccccccccccccccccccccccccccccccccccc";
        let of = |list: &[(&str, i64)]| {
            heat(
                &list
                    .iter()
                    .map(|(id, t)| (id.to_string(), commit(*t)))
                    .collect(),
            )
        };
        let h = of(&[(A, 1), (B, 1_000_000), (c, 1_000_001)]);
        assert_eq!((h[A], h[B], h[c]), (0., 0.5, 1.));
        let h = of(&[(A, 5), (NONE, 0)]);
        assert_eq!((h[A], h[NONE]), (0., 1.));
        assert_eq!(of(&[(A, 5)])[A], 1.);
    }

    #[test]
    fn the_version_before_comes_with_its_old_path() {
        assert_eq!(previous(None), None);
        assert_eq!(previous(Some(&commit(1))), None);
        let mut c = commit(1);
        c.previous = Some(BlamePrevious {
            commit: B.into(),
            path: "old.txt".into(),
        });
        let before = previous(Some(&c));
        assert_eq!(before.map(|r| r.path).as_deref(), Some("old.txt"));
    }

    #[test]
    fn versions_are_named_in_words() {
        let list = [entry(A, "modified", &[])];
        let say = |rev: Option<&str>| {
            let rev = BlameRev {
                rev: rev.map(Into::into),
                path: "a".into(),
            };
            describe(&rev, &list)
        };
        assert_eq!(say(None), "工作区（含未提交的改动）");
        assert_eq!(say(Some("HEAD")), "HEAD");
        assert_eq!(say(Some(A)), "aaaaaaa 改名");
        assert_eq!(say(Some(B)), "bbbbbbb");
        assert_eq!(say(Some(&format!("{A}^"))), "aaaaaaa 之前的版本");
    }
}
