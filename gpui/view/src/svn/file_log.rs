//! 文件历史里的 SVN：基线条目下面列出它含的 SVN 提交，Blame 里基线的行标出真正的出处。
//! 移植自 `src/engine/svnHistory.ts`（测试对应 `tests/vitest/svnHistory.test.ts`）。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::file_history::{BlameData, DeliveredState, FileHistoryEntry};
use jkk_core::engine::svn_file_history::{
    start_cursor, Cursor, GroupSpec, OverlayResult, OverlayTarget, SvnFetchError, SvnHistoryPage,
    SvnRevEntry, MAX_OVERLAY_TARGETS,
};
use jkk_core::engine::svn_xml::BlameRevAuthor;

use crate::history::is_uncommitted;

/// 列表里的一行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// git 历史里的第几条
    Entry(usize),
    /// 第几组基线里的第几个 SVN 提交
    Revision(usize, usize),
    /// 还有没加载的，正在加载，或者没取到要再试
    More,
}

/// 选中的是哪一条。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Commit(String),
    /// `baseline`：它列在哪条基线下面
    Revision {
        baseline: String,
        rev: u64,
    },
}

/// 一个文件的历史里，各条基线含的 SVN 提交，一页一页加载。
#[derive(Debug, Default)]
pub struct SvnLog {
    groups: Vec<GroupSpec>,
    hidden: Vec<u64>,
    /// 与 `groups` 一一对应，从新到旧
    loaded: Vec<Vec<SvnRevEntry>>,
    /// 与 `groups` 一一对应：从上一份接过来时已经查完的，不用再查
    done: Vec<bool>,
    /// 下一页从哪查，None 是全部查完
    cursor: Option<Cursor>,
    pub error: Option<SvnFetchError>,
    pub loading: bool,
}

/// 查一页要的东西。
pub struct Request {
    pub groups: Vec<GroupSpec>,
    pub hidden: Vec<u64>,
    pub cursor: Option<Cursor>,
}

impl SvnLog {
    pub fn new(entries: &[FileHistoryEntry]) -> Self {
        let mut log = SvnLog::default();
        for e in entries {
            let Some(svn) = &e.svn else { continue };
            if let Some(b) = &svn.baseline {
                log.groups.push(GroupSpec {
                    id: e.id.clone(),
                    path: e.path.clone(),
                    file_rev: b.file_rev,
                });
                log.hidden.extend(b.delivered_rev);
            }
            // 只看基线记的不够：交付录的基线与交付的提交内容相同，git 常常不列它
            if let Some(DeliveredState::Delivered { rev }) = svn.delivered {
                log.hidden.push(rev);
            }
        }
        log.hidden.sort_unstable();
        log.hidden.dedup();
        log.loaded = vec![Vec::new(); log.groups.len()];
        log.done = vec![false; log.groups.len()];
        // 一开始就带上起点：空的游标是「全部查完」，还没查就会写成一条都没有
        log.cursor = start_cursor(&log.groups);
        log
    }

    /// 问的是不是同一批东西。revision 的内容不会变，是的话已经加载的可以接着用。
    pub fn same_question(&self, other: &SvnLog) -> bool {
        self.groups == other.groups && self.hidden == other.hidden
    }

    /// 一组含哪些 revision，由它自己和更早那条基线的位置定。
    fn span(&self, g: usize) -> Option<(&GroupSpec, u64)> {
        let low = self.groups.get(g + 1).map_or(0, |older| older.file_rev);
        Some((self.groups.get(g)?, low))
    }

    /// 来了新基线、或者又交付了一个：没变的那几组把已经加载的接过来，不从头查。
    pub fn carry(&mut self, old: &SvnLog) {
        for g in 0..self.groups.len() {
            let same = |was: &usize| old.span(*was) == self.span(g);
            let Some(was) = (0..old.groups.len()).find(same) else {
                continue;
            };
            let shown = |e: &&SvnRevEntry| self.hidden.binary_search(&e.rev).is_err();
            let list = old.loaded[was].iter().filter(shown).cloned().collect();
            self.loaded[g] = list;
            self.done[g] = old.complete(was);
        }
        self.skip_known();
    }

    /// 游标越过已经有的。
    fn skip_known(&mut self) {
        while let Some(at) = &mut self.cursor {
            if self.done.get(at.group) != Some(&true) {
                let last = self.loaded.get(at.group).and_then(|list| list.last());
                if let Some(last) = last {
                    at.next_top = at.next_top.min(last.rev.saturating_sub(1));
                }
                return;
            }
            let group = at.group + 1;
            self.cursor = self.groups.get(group).map(|g| Cursor {
                group,
                peg_path: g.path.clone(),
                peg_rev: g.file_rev,
                next_top: g.file_rev,
            });
        }
    }

    /// 一组一组从新到旧查，查到哪一组，前面的就都查完了。
    fn complete(&self, g: usize) -> bool {
        self.done[g] || self.cursor.as_ref().is_none_or(|c| c.group > g)
    }

    /// 开始查下一页。正在查、或者没有要查的时候是 None。
    pub fn begin(&mut self) -> Option<Request> {
        if self.loading || self.cursor.is_none() {
            return None;
        }
        self.loading = true;
        self.error = None;
        Some(Request {
            groups: self.groups.clone(),
            hidden: self.hidden.clone(),
            cursor: self.cursor.clone(),
        })
    }

    /// 查回来一页。整个没查成时游标留在原地，可以再试。
    pub fn took(&mut self, page: Result<SvnHistoryPage, SvnFetchError>) {
        self.loading = false;
        let mut page = match page {
            Ok(page) => page,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        for (group, have) in self.groups.iter().zip(&mut self.loaded) {
            let seen: HashSet<u64> = have.iter().map(|e| e.rev).collect();
            let new = page.groups.remove(&group.id).unwrap_or_default();
            have.extend(new.into_iter().filter(|e| !seen.contains(&e.rev)));
        }
        self.cursor = page.cursor;
        self.error = page.error;
        self.skip_known();
    }

    fn group_of(&self, id: &str) -> Option<usize> {
        self.groups.iter().position(|g| g.id == id)
    }

    /// 列表从上到下的行。
    pub fn rows(&self, entries: &[FileHistoryEntry]) -> Vec<Row> {
        let mut rows = Vec::new();
        for (ix, e) in entries.iter().enumerate() {
            rows.push(Row::Entry(ix));
            if let Some(g) = self.group_of(&e.id) {
                rows.extend((0..self.loaded[g].len()).map(|at| Row::Revision(g, at)));
            }
        }
        // 正在加载时也留着这一行：拿掉的话滚到底的列表会跳一下
        if self.cursor.is_some() {
            rows.push(Row::More);
        }
        rows
    }

    /// 一行是哪一条；「加载更多」不是。
    pub fn pick_of(&self, row: Row, entries: &[FileHistoryEntry]) -> Option<Pick> {
        match row {
            Row::Entry(ix) => entries.get(ix).map(|e| Pick::Commit(e.id.clone())),
            Row::Revision(g, at) => self.at(g, at).map(|(group, e)| Pick::Revision {
                baseline: group.id.clone(),
                rev: e.rev,
            }),
            Row::More => None,
        }
    }

    pub fn at(&self, group: usize, at: usize) -> Option<(&GroupSpec, &SvnRevEntry)> {
        Some((self.groups.get(group)?, self.loaded.get(group)?.get(at)?))
    }

    pub fn find(&self, baseline: &str, rev: u64) -> Option<(&GroupSpec, &SvnRevEntry)> {
        let g = self.group_of(baseline)?;
        let at = self.loaded[g].iter().position(|e| e.rev == rev)?;
        self.at(g, at)
    }

    /// Blame 里点了 `rev`：已经列出来的就是它，被本地提交代表的看那个提交，都不是就看它所在的基线。
    pub fn pick_for(&self, rev: u64, baseline: &str, entries: &[FileHistoryEntry]) -> Option<Pick> {
        let listed = self.groups.iter().zip(&self.loaded);
        let hit = listed
            .filter(|(_, list)| list.iter().any(|e| e.rev == rev))
            .map(|(g, _)| &g.id)
            .next();
        if let Some(id) = hit {
            return Some(Pick::Revision {
                baseline: id.clone(),
                rev,
            });
        }
        let delivered = Some(DeliveredState::Delivered { rev });
        let state = |e: &FileHistoryEntry| e.svn.as_ref().and_then(|s| s.delivered.clone());
        let hit = entries.iter().find(|e| state(e) == delivered);
        let hit = hit.or_else(|| entries.iter().find(|e| e.id == baseline));
        hit.map(|e| Pick::Commit(e.id.clone()))
    }

    /// 基线条目上写的：含几次 SVN 提交，加载完没有。不是基线、没什么要说时是 None。
    pub fn status(&self, id: &str) -> Option<String> {
        let g = self.group_of(id)?;
        let n = self.loaded[g].len();
        Some(match (self.complete(g), n) {
            // 都由「已交付」的本地提交代表了，或者这个文件不归 SVN 管
            (true, 0) => return None,
            (true, n) => format!("{n} 次 SVN 提交"),
            (_, 0) if self.loading => "正在读取 SVN 日志…".to_string(),
            (_, 0) if self.error.is_some() => "没取到 SVN 明细".to_string(),
            (_, 0) => "SVN 明细还没加载".to_string(),
            (_, n) => format!("已加载 {n} 次 SVN 提交…"),
        })
    }

    /// 已经加载的说明，Blame 的提示里用。
    pub fn messages(&self) -> HashMap<u64, String> {
        let all = self.loaded.iter().flatten();
        all.map(|e| (e.rev, e.message.clone())).collect()
    }
}

/// Blame 的一行最终写谁。
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Git,
    Svn(BlameRevAuthor),
    /// 归在基线上，但没查到真正的出处
    Baseline,
}

/// 一版 Blame 的 SVN 出处。
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    /// 与 Blame 的行一一对应
    pub lines: Vec<Source>,
    /// 没对上出处的基线行数，不含查失败的
    pub unmapped: usize,
    /// 头一个查失败的原因
    pub failure: Option<SvnFetchError>,
}

/// 要去 SVN 查出处的文件。引擎一次只查这么多个，先查行数多的。
pub fn overlay_targets(blame: &BlameData) -> Vec<OverlayTarget> {
    let mut counts: Vec<(OverlayTarget, usize)> = Vec::new();
    let mut at: HashMap<(&str, &str), usize> = HashMap::new();
    for line in &blame.lines {
        let Some(file_rev) = baseline_rev(blame, &line.commit) else {
            continue;
        };
        let ix = *at
            .entry((&line.commit, &line.orig_path))
            .or_insert_with(|| {
                let target = OverlayTarget {
                    baseline_id: line.commit.clone(),
                    orig_path: line.orig_path.clone(),
                    file_rev,
                };
                counts.push((target, 0));
                counts.len() - 1
            });
        counts[ix].1 += 1;
    }
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    counts.truncate(MAX_OVERLAY_TARGETS);
    counts.into_iter().map(|(t, _)| t).collect()
}

fn baseline_rev(blame: &BlameData, commit: &str) -> Option<u64> {
    let info = blame
        .commits
        .get(commit)
        .filter(|_| !is_uncommitted(commit));
    Some(info?.baseline.as_ref()?.file_rev)
}

/// 把查到的出处套到每一行上。
pub fn apply_overlay(
    blame: &BlameData,
    targets: &[OverlayTarget],
    results: &[OverlayResult],
) -> Overlay {
    let by_key: HashMap<(&str, &str), &OverlayResult> = targets
        .iter()
        .zip(results)
        .map(|(t, r)| ((t.baseline_id.as_str(), t.orig_path.as_str()), r))
        .collect();
    let (mut unmapped, mut failure) = (0, None);
    let lines = blame.lines.iter().map(|line| {
        if baseline_rev(blame, &line.commit).is_none() {
            return Source::Git;
        }
        match by_key.get(&(line.commit.as_str(), line.orig_path.as_str())) {
            Some(OverlayResult::Mapped { lines }) => {
                let at = (line.orig_line as usize).checked_sub(1);
                if let Some(Some(who)) = at.and_then(|at| lines.get(at)) {
                    return Source::Svn(who.clone());
                }
                unmapped += 1;
            }
            Some(OverlayResult::Failed { error }) => {
                failure.get_or_insert_with(|| error.clone());
            }
            _ => unmapped += 1,
        }
        Source::Baseline
    });
    let lines = lines.collect();
    Overlay {
        lines,
        unmapped,
        failure,
    }
}

#[cfg(test)]
#[path = "file_log_tests.rs"]
mod tests;
