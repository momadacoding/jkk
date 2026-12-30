//! 把 SVN 历史与本地 git 历史接成一张图。移植自 `src/engine/svnGraph.ts`，
//! 测试对应 `tests/vitest/svnGraph.test.ts`。每条规则的来历写在那边的注释里。
//!
//! 引擎的 `CommitNode` 没有 SVN 那几个字段，多出来的信息放在 [`SvnNode`]，按节点 id 查。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::graph::{CommitNode, GraphData};
use jkk_core::engine::refs::RefPointer;
use jkk_core::engine::svn_log_cache::CachedRev;

use super::workdir::pseudo_commit;

/// 图上一个 SVN revision 比普通提交多出来的东西。
#[derive(Clone, Default)]
pub struct SvnNode {
    pub rev: u64,
    /// SVN 没给时间，`time` 是借来排序的，不能显示
    pub time_unknown: bool,
    /// 本机记下这个 revision 时录的基线提交
    pub baseline: Option<String>,
    /// 图上紧挨着的更早一个 revision 的基线。没有就算不出改动，不能拿更早的冒充
    pub diff_base: Option<String>,
    /// 历史已经到头，这是最早的一个
    pub first: bool,
    /// 收进这个 revision 的本地提交，新的在前
    pub delivered: Vec<CommitNode>,
    /// 基线和它带进来的提交，新的在前。交付录的基线自己什么都没改，改动在后面这些里；
    /// 与 `delivered` 不同，还有别的分支指着、照常画在图上的也算
    pub contents: Vec<String>,
}

/// 算不出一个 revision 的改动时，缺的是哪一头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// 它自己没在本机记过：同事刚提交、还没更新
    Own,
    /// 它自己有，前一个没有
    Previous,
    /// 它就是最早的，没有前一个
    First,
}

impl SvnNode {
    /// 两版基线之差，就是这一步在 git 管理的文件里改了什么。
    pub fn diff_scope(&self) -> Option<String> {
        let (base, own) = (self.diff_base.as_ref()?, self.baseline.as_ref()?);
        Some(format!("range:{base}..{own}"))
    }

    pub fn gap(&self) -> Option<Gap> {
        match (&self.baseline, &self.diff_base) {
            (Some(_), Some(_)) => None,
            (Some(_), None) if self.first => Some(Gap::First),
            (Some(_), None) => Some(Gap::Previous),
            (None, _) => Some(Gap::Own),
        }
    }

    /// 详情里要列出的本地提交。只有一个、标题和 SVN 说明一样、下面又看得到改动时，
    /// 再列一遍只是重复，不列。
    pub fn delivered_note(&self, message: &str) -> &[CommitNode] {
        match self.delivered.as_slice() {
            [only] if self.gap().is_none() && only.message.trim() == first_paragraph(message) => {
                &[]
            }
            all => all,
        }
    }
}

/// 与 git 的 `summary()` 同样取法：第一段，段内换行和连续空白并成一个空格。
fn first_paragraph(message: &str) -> String {
    let lines = message.trim().lines().map(str::trim);
    let first: Vec<&str> = lines.take_while(|l| !l.is_empty()).collect();
    let words: Vec<&str> = first.iter().flat_map(|l| l.split_whitespace()).collect();
    words.join(" ")
}

pub struct Spliced {
    pub commits: Vec<CommitNode>,
    /// 指向基线的改指对应的 SVN 节点：基线自己不在图上，不改的话 `svn/base` 的标签没有行可放
    pub refs: Vec<RefPointer>,
    pub nodes: HashMap<String, SvnNode>,
    /// 基线提交 → 图上代替它的 SVN 节点。同一个 revision 重建过会有几条
    pub baselines: HashMap<String, String>,
    /// 基线走到了、但手上的历史里还没有的 revision，取最新的
    pub missing: Option<u64>,
}

fn svn_id(rev: u64) -> String {
    format!("svn:{rev}")
}

/// 基线提交 → 它对应的 SVN 节点。混合基线没有「那一个 revision」，不在里面。
///
/// revision 还没拉到的也不在：第一次打开、断网时，基线先照常显示自己，不然 HEAD 停在上面就没有行可落。
fn baseline_map(commits: &[CommitNode], loaded: &HashSet<String>) -> HashMap<String, String> {
    commits
        .iter()
        .filter_map(|c| Some((c.id.clone(), svn_id(c.baseline_rev?))))
        .filter(|(_, svn)| loaded.contains(svn))
        .collect()
}

/// `revs` 按 revision 从大到小（引擎保证）。只给 SVN 混合仓库用：从 git-svn 迁来的
/// 普通仓库里也满是这种基线标记，接合会让它的大半历史消失。
pub fn splice(revs: &[CachedRev], data: GraphData) -> Spliced {
    let GraphData { commits, mut refs } = data;
    let loaded: HashSet<String> = revs.iter().map(|r| svn_id(r.rev)).collect();
    let to_svn = baseline_map(&commits, &loaded);
    // 同一个 revision 重建过会有几条基线：提交是新的在前，取第一条
    let mut baseline_of: HashMap<u64, &str> = HashMap::new();
    for c in &commits {
        if let Some(rev) = c.baseline_rev {
            baseline_of.entry(rev).or_insert(&c.id);
        }
    }
    let tips: HashSet<&str> = refs.iter().map(|r| r.hash.as_str()).collect();
    let (hidden, mut by_svn) = delivered(&commits, &to_svn, &loaded, &tips);

    let missing = commits
        .iter()
        .filter_map(|c| c.baseline_rev.or(c.baseline_floor))
        .filter(|rev| !loaded.contains(&svn_id(*rev)))
        .max();
    let by_id: HashMap<&str, &CommitNode> = commits.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut nodes = HashMap::new();
    let times = times(revs);
    let mut chain = Vec::with_capacity(revs.len());
    for (i, (r, (time, time_unknown))) in revs.iter().zip(times).enumerate() {
        let id = svn_id(r.rev);
        let older = revs.get(i + 1).map(|o| o.rev);
        let parent = older.map(svn_id);
        let parents: Vec<&str> = parent.iter().map(String::as_str).collect();
        chain.push(CommitNode {
            author: r.author.clone(),
            time,
            // 开头的空行会让标题变成空的
            message: r.message.trim_start().to_string(),
            ..pseudo_commit(&id, &parents)
        });
        let baseline = baseline_of.get(&r.rev).map(|b| b.to_string());
        let previous = older.and_then(|o| baseline_of.get(&o));
        let node = SvnNode {
            rev: r.rev,
            time_unknown,
            diff_base: baseline.as_ref().and(previous).map(|b| b.to_string()),
            contents: baseline
                .as_deref()
                .map(|b| contents(b, &by_id))
                .unwrap_or_default(),
            baseline,
            first: false,
            delivered: by_svn.remove(&id).unwrap_or_default(),
        };
        nodes.insert(id, node);
    }

    let mut all: Vec<CommitNode> = commits
        .into_iter()
        .filter(|c| !to_svn.contains_key(&c.id) && !hidden.contains(&c.id))
        .collect();
    for p in all.iter_mut().flat_map(|c| c.parents.iter_mut()) {
        if let Some(svn) = to_svn.get(p) {
            p.clone_from(svn);
        }
    }
    all.extend(chain);
    // 提交有条数上限，最老的那些父不在手上。留着连不上的父，布局会静默算错车道
    let known: HashSet<String> = all.iter().map(|c| c.id.clone()).collect();
    for c in &mut all {
        c.parents.retain(|p| known.contains(p));
        // 混合基线是工作分支通往 SVN 主线的唯一一段，断了整条分支就悬在外面
        let floor = c.baseline_floor.map(svn_id);
        if let Some(floor) = floor.filter(|f| c.parents.is_empty() && known.contains(f)) {
            c.parents.push(floor);
        }
    }
    for r in &mut refs {
        if let Some(svn) = to_svn.get(&r.hash) {
            r.hash.clone_from(svn);
        }
    }
    Spliced {
        commits: date_order(all),
        refs,
        nodes,
        baselines: to_svn,
        missing,
    }
}

/// 从一条基线往回走到更早的基线为止，途中的提交。
fn contents(baseline: &str, by_id: &HashMap<&str, &CommitNode>) -> Vec<String> {
    let mut found = vec![baseline.to_string()];
    let mut seen: HashSet<&str> = HashSet::new();
    let mut at = 0;
    while let Some(c) = found.get(at).and_then(|id| by_id.get(id.as_str())) {
        for p in &c.parents {
            let own = by_id
                .get(p.as_str())
                .is_some_and(|p| p.baseline_rev.is_none());
            if own && seen.insert(p) {
                found.push(p.clone());
            }
        }
        at += 1;
    }
    found
}

/// 已交付的本地提交：只能经由基线才走得到。它们的内容已经是 SVN 历史的一部分，不进图，
/// 归到对应的 SVN 节点。还有分支指着、或有别的分支从上面长出来的照常显示。
///
/// `commits` 子在父之前，一遍扫完即可。
fn delivered(
    commits: &[CommitNode],
    to_svn: &HashMap<String, String>,
    loaded: &HashSet<String>,
    tips: &HashSet<&str>,
) -> (HashSet<String>, HashMap<String, Vec<CommitNode>>) {
    // 交付录的基线记了真正提交出去的 revision 就认它：基线自己的可能是同事紧跟着提交的
    let target: HashMap<&str, String> = commits
        .iter()
        .filter_map(|c| {
            let own = to_svn.get(&c.id)?;
            Some((c.id.as_str(), c.delivered_rev.map_or(own.clone(), svn_id)))
        })
        .collect();
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for c in commits {
        for p in &c.parents {
            children.entry(p).or_default().push(&c.id);
        }
    }
    let mut hidden: HashSet<&str> = HashSet::new();
    let mut owner: HashMap<&str, &String> = HashMap::new();
    for c in commits {
        let id = c.id.as_str();
        if c.baseline_rev.is_some() || tips.contains(id) {
            continue;
        }
        let Some(kids) = children.get(id) else {
            continue;
        };
        // revision 还没拉到时不收起：收进一个不画的节点，等于整个看不见
        let settled = |k: &str| target.get(k).is_some_and(|svn| loaded.contains(svn));
        if !kids.iter().all(|k| settled(k) || hidden.contains(k)) {
            continue;
        }
        hidden.insert(id);
        let svn = kids
            .first()
            .and_then(|k| target.get(k).or_else(|| owner.get(k).copied()));
        if let Some(svn) = svn {
            owner.insert(id, svn);
        }
    }
    let mut by_svn: HashMap<String, Vec<CommitNode>> = HashMap::new();
    for c in commits {
        // 被取代的混合基线同样收起，但它不是谁交付的提交
        if let Some(svn) = owner
            .get(c.id.as_str())
            .filter(|_| c.baseline_floor.is_none())
        {
            by_svn.entry(svn.to_string()).or_default().push(c.clone());
        }
    }
    (hidden.into_iter().map(str::to_string).collect(), by_svn)
}

/// 两条各自有序的序列合成一条，规则同 `git log --date-order`：子一定在父之上，
/// 在此前提下越新越靠上，时间相同按输入顺序。
fn date_order(nodes: Vec<CommitNode>) -> Vec<CommitNode> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    let index: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();
    let parents: Vec<Vec<usize>> = nodes
        .iter()
        .map(|c| {
            c.parents
                .iter()
                .filter_map(|p| index.get(p.as_str()).copied())
        })
        .map(Iterator::collect)
        .collect();
    // 还没输出的子的个数，归零才轮得到
    let mut waiting = vec![0usize; nodes.len()];
    for &p in parents.iter().flatten() {
        waiting[p] += 1;
    }
    let mut ready: BinaryHeap<(i64, Reverse<usize>)> = (0..nodes.len())
        .filter(|&i| waiting[i] == 0)
        .map(|i| (nodes[i].time, Reverse(i)))
        .collect();
    let mut order = Vec::with_capacity(nodes.len());
    while let Some((_, Reverse(i))) = ready.pop() {
        order.push(i);
        for &p in &parents[i] {
            waiting[p] -= 1;
            if waiting[p] == 0 {
                ready.push((nodes[p].time, Reverse(p)));
            }
        }
    }
    let mut nodes: Vec<Option<CommitNode>> = nodes.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| nodes[i].take()).collect()
}

/// 每个 revision 排序用的时间，和「时间是不是借来的」。没有读权限的 revision，SVN 只给号码；
/// 留 0 会让它比所有提交都旧，主线从那里断开。先借更早的，再借更新的。
fn times(revs: &[CachedRev]) -> Vec<(i64, bool)> {
    let parsed: Vec<Option<i64>> = revs
        .iter()
        .map(|r| r.date.parse::<jiff::Timestamp>().ok())
        .map(|t| t.map(|t| t.as_second()))
        .collect();
    let mut older = vec![None; parsed.len()];
    let mut last = None;
    for (i, t) in parsed.iter().enumerate().rev() {
        older[i] = last;
        last = t.or(last);
    }
    let mut newer = None;
    parsed
        .iter()
        .zip(older)
        .map(|(t, older)| {
            newer = t.or(newer);
            match t {
                Some(t) => (*t, false),
                None => (older.or(newer).unwrap_or(0), true),
            }
        })
        .collect()
}

/// 混合基线那一行的标注；不是混合基线时为 None。只在 SVN 混合仓库里用。
pub fn mixed_baseline_label(c: &CommitNode) -> Option<String> {
    let floor = c.baseline_floor?;
    let count = |n: Option<u32>, what: &str| {
        let n = n.filter(|n| *n > 0)?;
        Some(format!("{n} 个文件{what}"))
    };
    let parts: Vec<String> = [
        count(c.baseline_newer, "在更新的 revision"),
        count(c.baseline_gone, "已删除"),
    ]
    .into_iter()
    .flatten()
    .collect();
    Some(format!("svn/base：r{floor} + {}", parts.join("，")))
}

#[cfg(test)]
#[path = "svn_tests.rs"]
mod tests;
