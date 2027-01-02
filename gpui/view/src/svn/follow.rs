//! 跟进做完说什么，冲突时让人判断什么。
//! 移植自 `src/engine/svnFollow.ts`，每一节的来历写在那边。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::svn_follow::{
    ConflictDetail, DiskVerdict, Evidence, FollowOutcome, FollowReport, RedrawReason,
};
use jkk_core::engine::svn_follow_index::StageDecision;
use jkk_core::engine::svn_leak::{Leak, LeakVerdict};

use super::sheet::{listed, short, AskUser, Pick, Said, Sheet, Style};
use super::update::MANUAL_WARNING;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Danger,
    Attention,
    Info,
}

#[derive(Default)]
struct Item {
    text: String,
    meta: String,
    compare: Option<DiffTarget>,
}

fn item(text: &str, meta: impl Into<String>) -> Item {
    Item {
        text: text.to_string(),
        meta: meta.into(),
        compare: None,
    }
}

fn plain<'a>(paths: impl IntoIterator<Item = &'a String>) -> Vec<Item> {
    paths.into_iter().map(|p| item(p, "")).collect()
}

type Groups = Vec<(String, Vec<Item>)>;

fn one(items: Vec<Item>) -> Groups {
    vec![(String::new(), items)]
}

struct Section {
    level: Level,
    title: String,
    note: String,
    groups: Groups,
    /// 留在旧基线上的，结果行里已经单独说了
    counted: bool,
}

/// 每组最多列这么多，再多画起来会卡。
const MAX_ITEMS: usize = 200;

type Subjects = BTreeMap<String, String>;

fn commit_name(c: &str, subjects: &Subjects) -> String {
    match subjects.get(c).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(s) => format!("{}「{s}」", short(c)),
        None => short(c).to_string(),
    }
}

fn by_commit(list: &[(String, Vec<String>)], subjects: &Subjects) -> Groups {
    list.iter()
        .map(|(c, paths)| (format!("提交 {}", commit_name(c, subjects)), plain(paths)))
        .collect()
}

fn is_sure(l: &Leak) -> bool {
    !l.hunks.is_empty() && l.hunks.iter().all(|h| h.verdict == LeakVerdict::Present)
}

fn leak_items<'a>(leaks: impl IntoIterator<Item = &'a Leak>) -> Vec<Item> {
    leaks
        .into_iter()
        .map(|l| item(&l.path, format!("分支 {}：{}", l.branch, l.subject)))
        .collect()
}

const LEAK_NOTE: &str = "这些本地补丁（Local-Only）里有改动已经或可能出现在了 SVN 上。";
const SNAPSHOT_NOTE: &str = "下面这些文件在提交里的内容与 SVN 上某个较新的版本逐字节相同（多半是 svn update 之后整包提交进 git 的）。如果你是有意停在那个版本，请从原提交里取回。";
const ACKED_NOTE: &str = "这些 Local-Only 改动是你在 TortoiseSVN 提交框里看过 jkk 的警告、点了 Proceed anyway 提交的，所以这次没有拦下跟进。只是留个记录，不用处理。";
const REMOVED: &str = "已从分支移除：内容都在 SVN 上了";

fn sections(r: &FollowReport) -> Vec<Section> {
    let pinned = {
        let at = r
            .pinned_ref
            .as_deref()
            .unwrap_or("refs/mygitclient/follow/<opid>");
        format!("原内容钉在 {at} 下，只保留最近几次跟进的。需要时用 git ls-tree -r {at} 列出来，再用 git show {at}:blobs/<oid> 取回。")
    };
    let subjects = &r.commit_subjects;
    let mut out = Vec::new();
    let mut add = |level, title: &str, note: String, groups: Groups| {
        out.push(Section {
            level,
            title: title.to_string(),
            note,
            groups,
            counted: true,
        });
    };
    if !r.verified {
        add(
            Level::Danger,
            "新基线没向服务器核对",
            "这次没能向服务器核对新基线（可能是断网），基线照样发布了。连上之后建议做一次体检：工具栏「SVN」→「体检基线」。".into(),
            Vec::new(),
        );
    }

    let overlaps: HashMap<&str, String> = r
        .overlap
        .iter()
        .map(|o| (o.path.as_str(), o.commits.join("、")))
        .collect();
    let drift = r.drift.iter().filter(|p| !r.restorable.contains(p));
    let drift = drift.map(|p| {
        let mut parts: Vec<String> = drift_lines(r, p).into_iter().collect();
        if let Some(c) = overlaps.get(p.as_str()) {
            parts.push(format!("改过它的提交：{c}"));
        }
        Item {
            compare: r.drift_range.as_ref().map(|d| DiffTarget::Range {
                from: d.from.clone(),
                to: d.to.clone(),
                file: p.clone(),
                old_file: None,
            }),
            ..item(p, parts.join(" · "))
        }
    });
    add(
        Level::Danger,
        "分支与磁盘对不上",
        "这些文件分支里的内容和磁盘上的 SVN 版本不同（或者分支把 SVN 已删的文件带了回来），「本地改动」里会出现它们。磁盘上的版本是对的，就把它提交进分支。例外：差的是「仅本地」补丁时别提交，那会把补丁删掉。".into(),
        one(drift.collect()),
    );

    // 丢弃了的提交里的补丁，分支上已经没有了；没移动的分支上还在
    let gone: HashSet<&String> = r.dropped.iter().collect();
    let stayed: HashSet<&String> = r.behind_branches.iter().map(|(b, _)| b).collect();
    let removed = |l: &&Leak| gone.contains(&l.commit) && !stayed.contains(&l.branch);
    let left = || r.leaks.iter().filter(|l| !removed(l));
    add(
        Level::Danger,
        "本地补丁可能进了 SVN",
        format!("{LEAK_NOTE}只是提醒，不影响这次跟进；带着这些补丁的其他分支不会自动移动，切过去时会提示手动跟进。确认是你有意提交的，就可以不管它。"),
        vec![
            ("这些改动已确认在 SVN 上".into(), leak_items(left().filter(|l| is_sure(l)))),
            ("拿不准".into(), leak_items(left().filter(|l| !is_sure(l)))),
            (REMOVED.into(), leak_items(r.leaks.iter().filter(removed))),
        ],
    );
    let (part, all): (Vec<&String>, Vec<&String>) = r
        .stage
        .lost
        .iter()
        .partition(|p| r.stage.partial.contains_key(*p));
    add(
        Level::Danger,
        "丢失的暂存",
        format!("这些暂存内容没能保留，已取 SVN 的版本。{pinned}"),
        one(plain(all)),
    );

    let held = r.held_back.iter().map(|h| item(&h.path, &h.reason));
    add(
        Level::Attention,
        "留在旧基线上的文件",
        "这些文件 SVN 侧的新内容这次没有跟进，原因写在每个文件后面；其余文件照常跟进了。处理好之后点「跟进」，或者等下一次自动跟进。".into(),
        one(held.collect()),
    );
    let restored: &[String] = r.restore.as_ref().map_or(&[], |x| &x.restored);
    let commits_of = |p: &String| {
        let commits = r.restore.as_ref().and_then(|x| x.commits.get(p));
        commits.map(|c| c.join("、")).unwrap_or_default()
    };
    let waiting = r.restorable.iter().filter(|p| !restored.contains(p));
    let waiting = waiting.map(|p| {
        let skips = r.restore.iter().flat_map(|x| &x.skipped);
        let why = skips.filter(|s| &s.path == p).map(|s| s.reason.clone());
        let mut parts: Vec<String> = why.collect();
        let from = commits_of(p);
        if !from.is_empty() {
            parts.push(format!("补丁来自 {from}"));
        }
        item(p, parts.join(" · "))
    });
    add(
        Level::Attention,
        "没放回的「仅本地」补丁",
        "跟进时，这些文件分支比磁盘只多「仅本地」补丁，磁盘上是 SVN 的版本。「本地改动」里会显示成删掉了补丁，不要提交，那会把补丁删掉。关掉这个框，顶部会有一行写着缺「仅本地」补丁：要补丁点「放回」，是你有意去掉的点「不放回」。暂时放不回的，等原因解除后才出现。".into(),
        one(waiting.collect()),
    );
    let part = part.into_iter().map(|p| {
        let t = r.stage.partial.get(p);
        let meta = t.map(|t| format!("{} 处改动里 {} 处已在 SVN 上", t.total, t.present));
        item(p, meta.unwrap_or_default())
    });
    add(
        Level::Attention,
        "部分已在 SVN 上的暂存",
        format!("这些暂存和 SVN 的新内容合不到一起，已取 SVN 的版本；暂存里有一部分改动 SVN 上已经有了，其余的请对照原内容确认还要不要。{pinned}"),
        one(part.collect()),
    );
    add(
        Level::Attention,
        "拿不准的暂存",
        "这些暂存原样保留：分不清它和你的提交谁先谁后，请确认。不需要的话取消暂存即可。".into(),
        one(plain(&r.stage.uncertain)),
    );
    add(
        Level::Attention,
        "按基线对齐的快照内容",
        format!("{SNAPSHOT_NOTE}重放时直接采用了新基线的版本。"),
        by_commit(&r.snapshot, subjects),
    );
    add(
        Level::Attention,
        "没换成 SVN 版本的路径",
        "这些路径你在 SVN 上提交过，但没有换成 SVN 的版本，提交照常重放了。原因是其中之一：提交里还有改动不在 SVN 的版本里（比如 TortoiseSVN 只提交了一部分）；更早的提交在同一个文件上已经照常重放，后面的只能跟着重放；核对时出错。分支里会留着这些改动；如果和磁盘对不上，对比后再决定留哪一边。".into(),
        by_commit(&r.not_rewritten, subjects),
    );
    let overlap = |same: bool| -> Vec<Item> {
        let list = r.overlap.iter().filter(|o| o.matches_disk == same);
        list.filter(|o| same || !r.drift.contains(&o.path))
            .map(|o| item(&o.path, o.commits.join("、")))
            .collect()
    };
    add(
        Level::Attention,
        "提交与 SVN 都改过、和磁盘不一致的文件",
        "分支上的提交改过这些文件，SVN 侧也有新内容，重放出来的分支版本和磁盘不一致，「本地改动」里显示的就是两者的差别。那是你还没提交的改动就不用管；如果出现了不是你做的改动（比如把同事的改动改回去），说明重放合错了，请以磁盘为准提交进分支。".into(),
        one(overlap(false)),
    );
    let behind = r.behind_branches.iter().map(|(b, why)| item(b, why));
    add(
        Level::Attention,
        "落后的分支",
        "这些分支没有移动，切过去时会提示手动跟进。".into(),
        one(behind.collect()),
    );

    let acked = &r.acknowledged_leaks;
    add(
        Level::Info,
        "提交时已确认的 Local-Only 改动",
        ACKED_NOTE.into(),
        vec![
            (
                String::new(),
                leak_items(acked.iter().filter(|l| !removed(l))),
            ),
            (REMOVED.into(), leak_items(acked.iter().filter(removed))),
        ],
    );
    let mut authors: BTreeMap<&str, Vec<Item>> = BTreeMap::new();
    for c in &r.changes {
        let who = c.author.as_deref().unwrap_or("（没有作者）");
        let list = authors.entry(who).or_default();
        list.push(item(&c.path, format!("r{}", c.rev)));
    }
    let mut changes: Groups = authors
        .into_iter()
        .map(|(a, items)| (a.to_string(), items))
        .collect();
    changes.push(("已在 SVN 上删除".into(), plain(&r.removed)));
    add(Level::Info, "跟进的文件", String::new(), changes);
    add(
        Level::Info,
        "一起移动的分支",
        "这些分支一起重放到了新基线上，没有动工作区。".into(),
        one(plain(&r.moved_branches)),
    );
    let restored = restored.iter().map(|p| item(p, commits_of(p)));
    add(
        Level::Info,
        "已放回的「仅本地」补丁",
        "跟进之后把这些补丁写回了磁盘：git 里是干净的，SVN 里它们会显示为已修改。".into(),
        one(restored.collect()),
    );
    add(
        Level::Info,
        "提交与 SVN 都改过、和磁盘一致的文件",
        "重放出来的分支版本与磁盘逐字节相同，不用处理。".into(),
        one(overlap(true)),
    );
    let merged = r.stage.decisions.iter();
    let merged = merged.filter(|(_, d)| matches!(d, StageDecision::Merged(_)));
    add(
        Level::Info,
        "合并的暂存",
        "这些暂存和 SVN 的新内容做了三方合并，结果留在暂存区。".into(),
        one(plain(merged.map(|(p, _)| p))),
    );
    add(
        Level::Info,
        "已被 SVN 取代的暂存",
        format!(
            "这些暂存的改动 SVN 的新版本里都已经有了，暂存区取了 SVN 的版本，没有丢内容。{pinned}"
        ),
        one(plain(&r.stage.superseded)),
    );
    add(
        Level::Info,
        "丢弃的暂存",
        format!("这些暂存是已提交版本之前的中间版本，已丢弃。{pinned}"),
        one(plain(&r.stage.discarded)),
    );
    let two_end = if r.two_end.is_empty() {
        String::new()
    } else {
        format!("其中 {} 是重放冲突后认出的：分支上对它们的净改动已经全部在 SVN 上，SVN 版本里别的改动也没碰到你改过的地方。", r.two_end.join("、"))
    };
    add(
        Level::Info,
        "换成 SVN 版本的路径",
        format!("这些路径你已经提交到了 SVN，提交里的版本让位给 SVN 的版本。{two_end}"),
        by_commit(&r.rewritten, subjects),
    );
    add(
        Level::Info,
        "按磁盘内容解决的冲突",
        "这些文件重放时冲突，按你的选择直接用了磁盘上的内容，提交里就是磁盘上的样子。".into(),
        by_commit(&r.disk_resolved, subjects),
    );
    let dropped = r
        .dropped
        .iter()
        .map(|c| item(&commit_name(c, subjects), ""));
    add(
        Level::Info,
        "丢弃的提交",
        if r.disk_resolved.is_empty() {
            "这些提交的内容都已经在 SVN 上，重放之后变空，不再保留。"
        } else {
            "这些提交重放之后变空，不再保留：内容已经在 SVN 上，或者按你的选择用了磁盘上的内容。原来的提交还能在 reflog 里找到。"
        }
        .into(),
        one(dropped.collect()),
    );

    for s in &mut out {
        s.counted = s.title != "留在旧基线上的文件";
        s.groups.retain(|(_, items)| !items.is_empty());
    }
    // 没核对过服务器的那一节没有文件，也要留着
    out.retain(|s| !s.groups.is_empty() || s.title.starts_with("新基线"));
    // 要紧的排前面；稳定排序，同级保持上面的次序
    out.sort_by_key(|s| s.level);
    out
}

fn drift_lines(r: &FollowReport, path: &String) -> Option<String> {
    let lines = r.drift_lines.get(path);
    if r.removed.contains(path) {
        let n = lines.filter(|l| !l.binary && l.added > 0);
        let n = n.map(|l| format!("（{} 行）", l.added)).unwrap_or_default();
        return Some(format!("SVN 上已删除，分支里还有这个文件{n}"));
    }
    let l = lines?;
    if l.binary {
        return Some("二进制文件，内容不同".into());
    }
    let mut parts = Vec::new();
    if l.added > 0 {
        parts.push(format!("多 {} 行", l.added));
    }
    if l.removed > 0 {
        parts.push(format!("少 {} 行", l.removed));
    }
    (!parts.is_empty()).then(|| format!("分支比 SVN {}", parts.join("、")))
}

/// 跟进完成。`auto`：没人点，是自己跟进的。
pub fn report(r: &FollowReport, auto: bool) -> Said {
    let sections = sections(r);
    let todo = sections
        .iter()
        .filter(|s| s.level != Level::Info && (s.counted || !auto))
        .count();
    let count = r.changes.len() + r.removed.len();
    let mut facts = vec![if count > 0 {
        format!("跟进了 {count} 个文件")
    } else {
        "分支已跟上基线".to_string()
    }];
    if !r.moved_branches.is_empty() {
        facts.push(format!("{} 条分支一起移动", r.moved_branches.len()));
    }
    if !r.held_back.is_empty() {
        facts.push(format!("{} 个文件留在旧基线上", r.held_back.len()));
    }
    let done = if auto {
        "已自动跟进 SVN 侧的新内容"
    } else {
        "跟进完成"
    };
    let title = if todo == 0 {
        done.to_string()
    } else {
        format!("{done}，有 {todo} 项要你留意")
    };
    let restored = r.restore.as_ref().map_or(0, |x| x.restored.len());
    let safe = if restored > 0 {
        format!("工作区里只放回了 {restored} 个文件的「仅本地」补丁，其余文件没有改动。")
    } else {
        "工作区里的文件没有改动。".to_string()
    };
    let mut sheet = Sheet::new(title.clone());
    sheet.text(&format!(
        "{}，基线最低在 r{}。{safe}",
        facts.join("，"),
        r.new_floor
    ));
    for s in sections {
        sheet.gap().add(Style::Heading, &s.title);
        if !s.note.is_empty() {
            let style = if s.level == Level::Danger {
                Style::Bad
            } else {
                Style::Dim
            };
            sheet.add(style, &s.note);
        }
        for (label, items) in s.groups {
            sheet.add(Style::Text, &label);
            let more = items.len().saturating_sub(MAX_ITEMS);
            for i in items.into_iter().take(MAX_ITEMS) {
                sheet.add(Style::Mono, &i.text);
                sheet.pick(i.compare.into_iter().map(Pick::Compare).collect());
                sheet.add(Style::Dim, &i.meta);
            }
            if more > 0 {
                sheet.add(Style::Dim, &format!("…还有 {more} 个"));
            }
        }
    }
    sheet.gap().add(
        Style::Dim,
        match r.evidence {
            Evidence::Hooks => "判定依据：TortoiseSVN 钩子事件",
            Evidence::Heuristic => "判定依据：作者和离开窗口时的快照",
        },
    );
    sheet.ask_user = Some(if r.stage.uncertain.is_empty() {
        AskUser::IfUnknown
    } else {
        AskUser::Always
    });
    Said {
        attention: todo > 0,
        title,
        summary: facts.join("，"),
        sheet: Some(sheet),
    }
}

/// 冲突框里点「用磁盘上的内容跟进」时要交回去的：用户看着的是哪些文件、哪一版基线。
/// 引擎按它核对，对不上就什么都不替换，重新问。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskChoice {
    pub files: Vec<String>,
    pub base: String,
    pub same_as_svn: Vec<String>,
}

/// 跟进没有走完，要人来判断。
#[derive(Debug, Clone)]
pub struct Conflict {
    pub sheet: Sheet,
    /// 能直接用磁盘上的内容
    pub disk: Option<DiskChoice>,
}

pub const DISK_LABEL: &str = "用磁盘上的内容跟进";

/// 只认 `NeedsManual`；别的结局返回 None。
pub fn conflict(o: &FollowOutcome) -> Option<Conflict> {
    let FollowOutcome::NeedsManual {
        at,
        files,
        leaks,
        acknowledged_leaks,
        stale_disk,
        snapshot,
        details,
        base,
        disk_ready,
        commit_subjects,
        redraw,
        ..
    } = o
    else {
        return None;
    };
    let mut sheet = Sheet::new(if *stale_disk {
        "这次要手动跟进"
    } else {
        "跟进遇到冲突"
    });
    let mut disk = None;
    if *stale_disk {
        sheet
            .text("基线已经发布，但当前分支落后基线，而下面这些文件磁盘上还是这条分支的旧内容（git 看着没改，TortoiseSVN 看着已修改）：")
            .add(Style::Mono, &listed(files))
            .gap()
            .text("只移动分支的话，这些文件会在「本地改动」里显示成把 SVN 上的内容改回去，提交就等于回退。分支和暂存区都没动。")
            .text("点「手动跟进」：未提交的改动先收起来，分支重放到新基线上时会把新内容写回磁盘，最后再把改动放回来。")
            .add(Style::Bad, MANUAL_WARNING);
    } else {
        let of: HashMap<&str, &ConflictDetail> =
            details.iter().map(|d| (d.path.as_str(), d)).collect();
        let commits: BTreeSet<&str> = details
            .iter()
            .map(|d| d.commit.as_deref().unwrap_or(at))
            .collect();
        // 点了按钮又弹出同一个框：第一句说为什么（与 `svnFollow.ts` 的 `redrawNote` 同一段话）
        if let Some(reason) = redraw {
            let why = match reason {
                RedrawReason::SvnAdvanced => "打开这个框之后 SVN 又有新提交，已按新版本重新检查。",
                RedrawReason::StateChanged => "打开这个框之后，磁盘上的冲突文件（或分支上的提交）又有改动，已按现在的内容重新检查。",
            };
            let next = if *disk_ready && !base.is_empty() {
                "分支还没动，请再点一次。"
            } else {
                "分支还没动，请看下面的新结果。"
            };
            sheet.text(&format!("{why}{next}")).gap();
        }
        let name = commit_name(at, commit_subjects);
        let which = if commits.len() > 1 {
            format!(
                "把分支上的提交重放到新基线上时（从 {name} 起 {} 个提交）",
                commits.len()
            )
        } else {
            format!("把提交 {name} 重放到新基线上时")
        };
        sheet.text(&format!(
            "基线已经发布，但{which}，有 {} 个文件冲突。分支和暂存区都没动。",
            files.len()
        ));
        for path in files {
            one_conflict(&mut sheet, path, of.get(path.as_str()).copied(), at, base);
        }
        sheet.gap();
        let same: Vec<String> = details
            .iter()
            .filter(|d| d.disk == Some(DiskVerdict::SameAsSvn))
            .map(|d| d.path.clone())
            .collect();
        if *disk_ready && !base.is_empty() {
            sheet.text(&format!(
                "点「{DISK_LABEL}」：你的提交里，上面列出的文件会变成磁盘上的样子，不写工作区。"
            ));
            if !same.is_empty() {
                sheet.add(Style::Bad, &format!("其中 {} 个文件磁盘上就是 SVN 的新版本：分支上的提交对它们的改动会去掉，只改了这些文件的提交会整个去掉（原来的提交还能在 reflog 里找到）。", same.len()));
            }
            disk = Some(DiskChoice {
                files: files.clone(),
                base: base.clone(),
                same_as_svn: same,
            });
        } else {
            sheet
                .text("这需要人来判断。点「手动跟进」：未提交的改动会先收起来，分支重放到新基线上，冲突由你解决，最后再把改动放回来。")
                .add(Style::Bad, MANUAL_WARNING);
        }
    }
    let snapshot: Vec<String> = snapshot
        .iter()
        .flat_map(|(c, paths)| paths.iter().map(move |p| format!("{p}（{}）", short(c))))
        .collect();
    if !snapshot.is_empty() {
        sheet
            .gap()
            .text(&format!(
                "{SNAPSHOT_NOTE}手动跟进时这些文件会直接采用新基线的版本，不会报冲突："
            ))
            .add(Style::Mono, &listed(&snapshot));
    }
    let lines = |leaks: &[Leak]| -> Vec<String> {
        leaks
            .iter()
            .map(|l| {
                let unsure = if is_sure(l) { "" } else { "，拿不准" };
                format!("{}（分支 {}：{}{unsure}）", l.path, l.branch, l.subject)
            })
            .collect()
    };
    for (note, leaks) in [(LEAK_NOTE, leaks), (ACKED_NOTE, acknowledged_leaks)] {
        if !leaks.is_empty() {
            sheet
                .gap()
                .text(note)
                .add(Style::Mono, &listed(&lines(leaks)));
        }
    }
    sheet.gap().add(
        Style::Dim,
        "现在不想处理就点「取消」，什么都不会动。之后点顶部横幅上的「跟进」会回到这一步。",
    );
    Some(Conflict { sheet, disk })
}

fn one_conflict(sheet: &mut Sheet, path: &str, d: Option<&ConflictDetail>, at: &str, base: &str) {
    let verdict = d.and_then(|d| d.disk.as_ref());
    let rev = d.and_then(|d| d.svn_rev);
    let origin = match (d, rev) {
        (Some(d), _) if d.svn_removed => "SVN 上删除了它，你的提交改过它。".to_string(),
        (Some(d), Some(rev)) => {
            let who = d.svn_author.as_deref().map(|a| format!(" {a}"));
            format!(
                "SVN 上 r{rev}{} 改过，你的提交也改了同一处。",
                who.unwrap_or_default()
            )
        }
        _ => "你的提交和 SVN 的新内容改了同一处。".to_string(),
    };
    let usable = verdict == Some(&DiskVerdict::Usable);
    let compare = (!base.is_empty()).then(|| {
        if usable {
            return DiffTarget::Worktree {
                from: base.to_string(),
                file: path.to_string(),
            };
        }
        // 比这个文件自己冲突的那个提交：`at` 只是第一个冲突的
        let to = d.and_then(|d| d.commit.as_deref()).unwrap_or(at);
        DiffTarget::Range {
            from: base.to_string(),
            to: to.to_string(),
            file: path.to_string(),
            old_file: None,
        }
    });
    sheet
        .gap()
        .add(Style::Mono, path)
        .pick(compare.into_iter().map(Pick::Compare).collect())
        .add(Style::Dim, &origin);
    match verdict {
        Some(DiskVerdict::Usable) => {
            sheet.add(
                Style::Good,
                "✓ 你已经在 SVN 里合并好了，磁盘上就是合并结果。对比：左边 SVN 新版本，右边磁盘上的合并结果。",
            );
        }
        Some(DiskVerdict::SameAsSvn) => {
            sheet.add(Style::Good, "✓ 磁盘上就是 SVN 的新版本。用它跟进的话，你的提交对这个文件的改动会从分支上去掉。对比：左边 SVN 新版本，右边你的提交。");
        }
        Some(DiskVerdict::Refused { reason }) => {
            sheet.add(Style::Bad, &format!("✗ 不能直接用磁盘上的内容：{reason}"));
        }
        None => {}
    }
    if let Some(preview) = d.and_then(|d| d.preview.as_deref()) {
        sheet.add(
            Style::Dim,
            "第一处冲突，上半是 SVN 的新版本，下半是你的提交：",
        );
        sheet.add(Style::Mono, preview);
    }
}

/// 切到停在旧基线上的分支之前。
pub fn behind_sheet(branch: &str) -> Sheet {
    let mut sheet = Sheet::new("切换到落后基线的分支");
    sheet
        .text(&format!("分支 {branch} 还停在更早的基线上。「切换并手动跟进」切过去之后接着把它重放到新基线上，未提交的改动会先收起来，冲突由你解决。"))
        .gap()
        .add(Style::Bad, "不跟进的话，之后用 TortoiseSVN 提交，可能会退回同事已经提交的内容：切过去时磁盘会换回这条分支的旧内容，TortoiseSVN 把它们显示成「已修改」。");
    sheet
}
