use crate::error::Result;
use git2::Repository;
use serde::Serialize;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CommitNode {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    /// **提交时间**（committer date）。排序、图布局、标签排序都用它，别换成作者时间。
    pub time: i64,
    /// 作者时间（author date），**只在和 `time` 不同时才有值**。
    ///
    /// 跟进、rebase、cherry-pick、amend 重放提交时保留作者时间、把提交时间改成当时。
    /// jkk 每次跟进都重放分支上的提交，只显示提交时间的话补丁永远像是刚写的
    /// （2026-11-26 报告）。显示用它，和 `git log`、文件历史、blame 一致。
    /// 两个时间相同时省掉：绝大多数提交如此，前端缺省退回 `time`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_time: Option<i64>,
    /// **只有标题**（`commit.summary()`，第一段且空白已折叠）。
    ///
    /// 提交列表一行一条，正文放不下也没人看。要正文里的东西请走下面两个字段，
    /// 不要指望从这里解析——`svn_graph_contract.rs` 把这条约定钉成了测试。
    pub message: String,
    /// 这个 commit 的 `git-svn-id` trailer 记的 revision（spec §6.4.1）；
    /// 不是基线就是 `None`。
    ///
    /// # 为什么解析放在这里，而不是前端
    ///
    /// trailer 写在 message 的**正文**里，而上面的 `message` 是 `summary()`，
    /// 只有第一段。前端拿到的数据里根本没有这一行，在那边解析必然恒为 None
    /// ——2026-09-16 独立 review 发现的就是这个，整个混合图接合静默不生效。
    ///
    /// 解析用 `svn_basemap::parse_message`，与录制、读回基线的是同一份实现，
    /// 不存在两侧规则漂移的问题。
    ///
    /// **只在单值基线上有值。** 混合基线没有「那一个 revision」：有值的话前端会把它从图上删掉、
    /// 挂到 `svn:<floor>`，顶掉 floor 节点原本的基线（分析 §6.9）。混合基线看下面三个字段。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_rev: Option<u64>,
    /// 混合基线的 floor；其余提交是 `None`。有值就是混合基线。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_floor: Option<u64>,
    /// 混合基线里 revision 比 floor 新的文件数，可以是 0（只有墓碑）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_newer: Option<u32>,
    /// 混合基线的墓碑数；没有墓碑时缺省。只有墓碑的基线靠它才说得清「混合」在哪。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_gone: Option<u32>,
    /// 交付录的基线额外记下的「真正提交出去的 revision」（`Delivered-Rev:`）。
    ///
    /// `baseline_rev` 是交付之后更新到的 revision：中间同事紧跟着提交时它是同事的，图上收起的
    /// 本地提交按它归属就会挂到同事名下（2026-10-16 review）。初始化、更新录的基线没有这一项。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_rev: Option<u64>,
    /// `Local-Only: true`（spec §6.7）：用户勾了「仅本地，不交付」。
    /// 同样只能从正文里看出来。
    #[serde(skip_serializing_if = "is_false")]
    pub local_only: bool,
}

/// `skip_serializing_if` 用。普通 git 仓库的每一条提交都会带上这两个字段，
/// 5000 条 × 两个恒定值是白给的传输量。
fn is_false(b: &bool) -> bool {
    !*b
}

/// `Local-Only: true`（spec §6.7）。键按 git 的惯例大小写不敏感，
/// 且**逐行完整匹配**——正文里顺口提到这个词的提交不算。
/// `svn_deliver` 用同一份判定摘掉本地补丁——两处规则不能漂移。
pub(crate) fn parse_local_only(message: &str) -> bool {
    message.lines().any(|line| {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            return false;
        };
        key.eq_ignore_ascii_case("local-only") && value.trim().eq_ignore_ascii_case("true")
    })
}

#[derive(Serialize)]
pub struct GraphData {
    pub commits: Vec<CommitNode>,
    pub refs: Vec<crate::engine::refs::RefPointer>,
}

pub fn load(path: &str) -> Result<GraphData> {
    let repo = Repository::open(path)?;
    // 先收 refs：下面 revwalk 要用里面已经 peel 好的 tag 目标做起点，
    // 在这里重新 peel 一遍等于把 refs.rs 的逻辑抄第二份。
    let mut refs = crate::engine::refs::collect(&repo)?;
    let mut walk = repo.revwalk()?;
    // TOPOLOGICAL 只保证「子在父之前」，互不相关的两个提交之间顺序是任意的，
    // 取决于下面 push 的顺序。加上 TIME 才是 `git log --date-order` 的语义：
    // 在不破坏拓扑的前提下按提交时间从新到旧。
    //
    // 少了 TIME 会有具体的视觉后果：一个比合并提交更新的未合并分支 tip 会掉到
    // 合并提交下面，而合并连向第二父的线正好经过该 tip 所在的车道，
    // 于是那条线从它的圆点上穿过去，看上去它不是分支 tip 而是合并线的中转点。
    walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::TIME)?;
    // HEAD 还没有提交（空仓库、orphan 分支）时没有起点可 push，其他分支和 tag 照常。
    // 一个起点都没有时 revwalk 直接结束，图为空。损坏的 HEAD 不在此列，照旧报错
    if crate::engine::repo::unborn_branch(&repo)?.is_none() {
        walk.push_head()?;
    }
    for branch in crate::engine::refs::branches(&repo, None)? {
        if let Some(oid) = branch.get().target() {
            walk.push(oid)?;
        }
    }
    // tag 也当起点：一条提交可能只被 tag 指着（分支已经挪走），不 push 的话它不进图，
    // 侧边栏点这个 tag 就会定位失败。
    //
    // 只取 tag，不顺手把 other 也 push 进来——refs/stash、refs/notes 会把一堆
    // 与提交历史无关的东西拉进图里。
    //
    // push 失败就跳过：一条悬空或损坏的 tag 不该让整张图加载失败。
    for r in refs.iter().filter(|r| r.kind == "tag") {
        if let Ok(oid) = git2::Oid::from_str(&r.hash) {
            let _ = walk.push(oid);
        }
    }

    let mut commits = Vec::new();
    let limit = 5000;
    for oid in walk {
        let oid = oid?;
        let commit = repo.find_commit(oid)?;
        // 正文只在这里用一次：解析完就丢，不进 payload。
        let full = commit.message().unwrap_or("");
        let base = crate::engine::svn_basemap::parse_message(full);
        let single = base.as_ref().filter(|m| m.is_single());
        let mixed = base.as_ref().filter(|m| !m.is_single());
        let author = commit.author();
        let time = commit.time().seconds();
        let author_time = Some(author.when().seconds()).filter(|&t| t != time);
        commits.push(CommitNode {
            id: oid.to_string(),
            parents: commit.parent_ids().map(|id| id.to_string()).collect(),
            author: author.name().unwrap_or("").to_string(),
            time,
            author_time,
            message: commit.summary().unwrap_or("").to_string(),
            baseline_rev: single.map(|m| m.floor),
            baseline_floor: mixed.map(|m| m.floor),
            baseline_newer: mixed.map(|m| m.revs.len() as u32),
            baseline_gone: mixed
                .filter(|m| !m.gone.is_empty())
                .map(|m| m.gone.len() as u32),
            delivered_rev: crate::engine::svn_baseline::parse_delivered_rev(full),
            local_only: parse_local_only(full),
        });
        if commits.len() >= limit {
            break;
        }
    }

    // reflog 证据只对图里的提交有用：amend 掉的、5000 条之外的都用不上。从不 gc 的仓库
    // reflog 会一直长，不裁的话每次刷新都把它整串发给前端。
    let in_graph: std::collections::HashSet<&str> = commits.iter().map(|c| c.id.as_str()).collect();
    for r in &mut refs {
        r.made_here.retain(|oid| in_graph.contains(oid.as_str()));
    }

    Ok(GraphData { commits, refs })
}

/// 一个提交的完整说明（标题 + 正文，结尾的空白去掉）。
///
/// 图里的 `CommitNode::message` 只有标题，详情面板要看正文时按需读这一个。
/// 不是 UTF-8 的说明按有损方式转，不报错：能看清大半比什么都不显示有用。
pub fn commit_message(path: &str, id: &str) -> Result<String> {
    let repo = Repository::open(path)?;
    let commit = repo.find_commit(git2::Oid::from_str(id)?)?;
    Ok(String::from_utf8_lossy(commit.message_bytes())
        .trim_end()
        .to_string())
}
