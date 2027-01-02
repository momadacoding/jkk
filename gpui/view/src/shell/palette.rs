//! 命令窗口（Ctrl+P）：条目从哪来、怎么匹配、怎么排。移植自 `src/engine/commandPalette.ts` 与
//! `paletteEntries.ts`（测试对应 `tests/vitest/` 下同名的两个）。
//!
//! SVN 只有「更新」和「按组提交」；体检、钩子、扩展名等搬过来时再加。

use std::collections::HashMap;

use jkk_core::engine::custom_config::CustomCommand;
use jkk_core::engine::path::normalize;
use jkk_core::engine::refs::RefPointer;
use jkk_core::engine::session::RecentRepo;
use jkk_core::engine::worktree::Worktree;
use jkk_core::vcs::Capabilities;

use crate::history::Tab;
use crate::remote::toolbar::{visible, ToolbarAction};

/// 顺序就是同分时分组的先后。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Repo,
    Branch,
    Worktree,
    Command,
    /// 第二步里选的文件，不和别的混在一起
    File,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Repo => "仓库",
            Group::Branch => "分支",
            Group::Worktree => "工作区",
            Group::Command => "命令",
            Group::File => "文件",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// 切到这个仓库的标签页，没开着就打开
    Open(String),
    Checkout(String),
    /// 远程分支短名，建同名的本地分支
    CheckoutRemote(String),
    Toolbar {
        action: ToolbarAction,
        ctrl: bool,
    },
    /// 自定义命令在列表里的下标：id 允许重复，按 id 找会总跑第一条
    Custom(usize),
    PickRepo,
    Settings,
    Commits,
    Changes,
    Search,
    NewBranch,
    SvnUpdate,
    SvnGroupCommit,
    SvnCheck,
    SvnExtend,
    SvnHooks,
    /// 先选一个文件，再看它的历史或 Blame
    PickFile(Tab),
    File(Tab, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 不重复，最近用过的按它记
    pub id: String,
    pub group: Group,
    pub label: String,
    /// 行尾的说明
    pub detail: String,
    /// 不显示、只参与匹配的英文：打开时多半是英文输入状态
    pub keywords: &'static str,
    /// 现在做不了的原因。照样搜得到，回车不执行
    pub blocked: Option<&'static str>,
    pub act: Act,
}

impl Entry {
    fn new(id: String, group: Group, label: impl Into<String>, act: Act) -> Self {
        Entry {
            id,
            group,
            label: label.into(),
            detail: String::new(),
            keywords: "",
            blocked: None,
            act,
        }
    }

    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    fn command(id: &str, label: &str, keywords: &'static str, act: Act) -> Self {
        let mut e = Entry::new(format!("cmd:{id}"), Group::Command, label, act);
        e.keywords = keywords;
        e
    }
}

/// 目录名。
pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or_default();
    if name.is_empty() {
        path
    } else {
        name
    }
}

/// 开着的标签页，和最近打开过、还在的仓库。
pub fn repo_entries(tabs: &[&str], active: Option<usize>, recent: &[RecentRepo]) -> Vec<Entry> {
    let entry = |path: &str, detail: &str| {
        let act = Act::Open(path.to_string());
        Entry::new(format!("repo:{path}"), Group::Repo, basename(path), act).detail(detail)
    };
    let open = tabs.iter().enumerate().map(|(ix, path)| {
        let here = active == Some(ix);
        entry(path, if here { "当前" } else { "已打开" })
    });
    let recent = recent
        .iter()
        .filter(|r| r.exists)
        .filter(|r| !tabs.iter().any(|t| normalize(t) == normalize(&r.path)))
        .map(|r| entry(&r.path, "最近"));
    open.chain(recent).collect()
}

pub fn app_entries() -> Vec<Entry> {
    vec![
        Entry::command("open-repo", "打开仓库…", "open repository", Act::PickRepo),
        Entry::command("settings", "设置", "settings preferences", Act::Settings),
    ]
}

/// 正显示的仓库。
pub struct Scope<'a> {
    pub refs: &'a [RefPointer],
    pub head: Option<&'a str>,
    pub worktrees: &'a [Worktree],
    pub path: &'a str,
    pub caps: Capabilities,
    /// 有同步操作在跑
    pub busy: bool,
    /// SVN 混合仓库才有：现在能不能更新
    pub svn: Option<bool>,
    /// 现在不该体检基线的原因
    pub svn_check: Option<&'static str>,
    /// 现在不能纳入扩展名的原因
    pub svn_extend: Option<&'static str>,
    /// 还没有提交
    pub unborn: bool,
    pub commands: &'a [CustomCommand],
}

pub fn scope_entries(s: &Scope) -> Vec<Entry> {
    let mut out = Vec::new();
    let short = |r: &RefPointer, kind: &str, prefix: &str| {
        let name = r.name.strip_prefix(prefix).filter(|_| r.kind == kind);
        name.map(str::to_string)
    };
    let local = s
        .refs
        .iter()
        .filter_map(|r| short(r, "branch", "refs/heads/"));
    out.extend(local.filter(|n| s.head != Some(n)).map(|n| {
        let act = Act::Checkout(n.clone());
        Entry::new(format!("branch:{n}"), Group::Branch, n, act)
    }));
    if s.caps.remotes {
        let remote = s.refs.iter();
        let remote = remote.filter_map(|r| short(r, "remote", "refs/remotes/"));
        // `origin/HEAD` 只是指向默认分支，检出它会建出一条叫 HEAD 的分支
        out.extend(remote.filter(|n| !n.ends_with("/HEAD")).map(|n| {
            let act = Act::CheckoutRemote(n.clone());
            Entry::new(format!("remote:{n}"), Group::Branch, n, act).detail("远程")
        }));
    }
    if s.caps.worktrees {
        let others = s.worktrees.iter();
        let others = others.filter(|w| normalize(&w.path) != normalize(s.path));
        out.extend(others.map(|w| {
            let act = Act::Open(w.path.clone());
            let id = format!("worktree:{}", w.path);
            Entry::new(id, Group::Worktree, basename(&w.path), act).detail(w.branch.clone())
        }));
    }
    if let Some(ready) = s.svn {
        for (id, label, keywords, act) in [
            ("svn-update", "SVN 更新", "svn update", Act::SvnUpdate),
            (
                "svn-group",
                "按组提交到 SVN…",
                "svn group commit",
                Act::SvnGroupCommit,
            ),
        ] {
            let mut e = Entry::command(id, label, keywords, act);
            e.blocked = (!ready).then_some("正在执行别的操作，或上一次 SVN 操作还没收尾");
            out.push(e);
        }
        let mut e = Entry::command(
            "svn-check",
            "体检 SVN 基线",
            "svn check baseline",
            Act::SvnCheck,
        );
        e.blocked = s.svn_check;
        out.push(e);
        let mut e = Entry::command(
            "svn-extend",
            "纳入更多扩展名…",
            "svn extensions",
            Act::SvnExtend,
        );
        e.blocked = s.svn_extend;
        out.push(e);
        out.push(Entry::command(
            "svn-hooks",
            "TortoiseSVN 钩子…",
            "hooks",
            Act::SvnHooks,
        ));
    }
    for action in visible(&s.caps) {
        for ctrl in [false, true] {
            let act = Act::Toolbar { action, ctrl };
            let id = format!("{}{}", action.label(), if ctrl { ":ctrl" } else { "" });
            let mut e = Entry::command(&id, action.full_label(ctrl), "", act);
            e.blocked = s.busy.then_some("正在执行别的操作");
            out.push(e);
        }
    }
    out.extend([
        Entry::command("commits", "提交历史", "commits history log", Act::Commits),
        Entry::command("changes", "本地改动", "local changes status", Act::Changes),
        Entry::command("search", "搜提交", "search find commits", Act::Search),
        Entry::command(
            "new-branch",
            "新建分支…",
            "new create branch",
            Act::NewBranch,
        ),
    ]);
    for (id, label, keywords, tab) in [
        (
            "file-history",
            "文件历史…",
            "file history log",
            Tab::History,
        ),
        ("blame", "Blame…", "annotate", Tab::Blame),
    ] {
        let mut e = Entry::command(id, label, keywords, Act::PickFile(tab));
        e.blocked = s.unborn.then_some("还没有提交");
        out.push(e);
    }
    out.extend(s.commands.iter().enumerate().map(|(ix, c)| {
        let id = format!("custom:{ix}:{}", c.id);
        let entry = Entry::new(id, Group::Command, c.label.clone(), Act::Custom(ix));
        // 默认几条的英文名也搜得到
        let keywords = match c.id.as_str() {
            "terminal" => "terminal",
            "explorer" | "finder" | "files" => "explorer finder files",
            _ => "",
        };
        Entry { keywords, ..entry }.detail("自定义命令")
    }));
    out
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Match {
    pub score: f32,
    /// 命中的是第几个字符，用来标亮。按英文关键词、组名命中时为空
    pub positions: Vec<usize>,
}

/// 查询里的字按顺序出现就算命中，不分大小写，忽略空白。
/// 连着的、在词开头的加分，第一个命中越靠后扣得越多。
pub fn fuzzy(query: &str, text: &str) -> Option<Match> {
    let mut chars = text.chars().enumerate();
    let mut found = Match::default();
    let mut before: Option<char> = None;
    for wanted in query.chars().filter(|c| !c.is_whitespace()) {
        let (at, starts) = loop {
            let (at, c) = chars.next()?;
            let starts = match before.replace(c) {
                None => true,
                Some(p) => "/\\-_. ".contains(p) || (p.is_lowercase() && c.is_uppercase()),
            };
            if c.to_lowercase().eq(wanted.to_lowercase()) {
                break (at, starts);
            }
        };
        let follows = at > 0 && found.positions.last() == Some(&(at - 1));
        found.score += 1. + if follows { 5. } else { 0. } + if starts { 8. } else { 0. };
        found.positions.push(at);
    }
    if let Some(first) = found.positions.first() {
        found.score -= *first as f32 * 0.1;
    }
    Some(found)
}

/// 什么都没输入时，每组最多列几条
const PER_GROUP: usize = 5;
/// 最多列几条：翻不到的再多打一个字就出来了
const LIMIT: usize = 50;

/// 先比分数，再看最近用过没有，再按分组，最后按原来的先后。返回下标和命中了哪里。
pub fn rank(entries: &[Entry], query: &str, recent: &[String]) -> Vec<(usize, Match)> {
    let empty = query.trim().is_empty();
    let hit = |e: &Entry| -> Option<Match> {
        if empty {
            return Some(Match::default());
        }
        // 看得见的字命中的优先，其次英文关键词，再其次带上组名（「分支 log」）
        let hidden = |text: &str, less: f32| {
            fuzzy(query, text).map(|m| Match {
                score: m.score - less,
                positions: Vec::new(),
            })
        };
        fuzzy(query, &e.label)
            .or_else(|| hidden(e.keywords, 5.))
            .or_else(|| hidden(&format!("{} {}", e.group.label(), e.label), 10.))
    };
    let used = |e: &Entry| {
        recent
            .iter()
            .position(|id| *id == e.id)
            .unwrap_or(usize::MAX)
    };
    let mut found: Vec<_> = entries
        .iter()
        .enumerate()
        .filter_map(|(ix, e)| Some((ix, e, hit(e)?)))
        .collect();
    found.sort_by(|(a_ix, a, a_hit), (b_ix, b, b_hit)| {
        b_hit
            .score
            .total_cmp(&a_hit.score)
            .then(used(a).cmp(&used(b)))
            .then(a.group.cmp(&b.group))
            .then(a_ix.cmp(b_ix))
    });
    if empty {
        let mut seen: HashMap<Group, usize> = HashMap::new();
        found.retain(|(_, e, _)| {
            let n = seen.entry(e.group).or_default();
            *n += 1;
            *n <= PER_GROUP
        });
        // 没在搜时按组排，一组一组好认
        found.sort_by_key(|(_, e, _)| e.group);
    }
    found.truncate(LIMIT);
    found.into_iter().map(|(ix, _, m)| (ix, m)).collect()
}

/// 第二步选文件：在整个路径里找，落在文件名里的字多加分。同分时短的在前：
/// 文件名正好是查询词的那个，通常就是要找的。
pub fn rank_files(paths: &[String], query: &str, tab: Tab) -> Vec<(Entry, Match)> {
    let entry = |path: &String, hit| {
        let act = Act::File(tab, path.clone());
        (
            Entry::new(format!("file:{path}"), Group::File, path, act),
            hit,
        )
    };
    if query.trim().is_empty() {
        let first = paths.iter().take(LIMIT);
        return first.map(|p| entry(p, Match::default())).collect();
    }
    let mut found: Vec<_> = paths
        .iter()
        .filter_map(|path| {
            let mut hit = fuzzy(query, path)?;
            let name = path.rfind('/').map_or(0, |at| path[..=at].chars().count());
            hit.score += 3. * hit.positions.iter().filter(|p| **p >= name).count() as f32;
            Some((path, hit))
        })
        .collect();
    found.sort_by(|(a, a_hit), (b, b_hit)| {
        let score = b_hit.score.total_cmp(&a_hit.score);
        score.then(a.len().cmp(&b.len()))
    });
    found.truncate(LIMIT);
    found.into_iter().map(|(p, hit)| entry(p, hit)).collect()
}

/// 用过的挪到最前。只在这次打开期间记着。
pub fn touch(recent: &mut Vec<String>, id: &str) {
    recent.retain(|r| r != id);
    recent.insert(0, id.to_string());
    recent.truncate(20);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::link::tests::{pointer, worktree};

    fn score(query: &str, text: &str) -> f32 {
        fuzzy(query, text).map_or(f32::MIN, |m| m.score)
    }

    fn entry(group: Group, label: &str) -> Entry {
        Entry::new(format!("{group:?}:{label}"), group, label, Act::Settings)
    }

    fn found<'a>(entries: &'a [Entry], query: &str, recent: &[&str]) -> Vec<&'a str> {
        let recent: Vec<_> = recent.iter().map(|r| (*r).to_string()).collect();
        let hits = rank(entries, query, &recent);
        hits.iter()
            .map(|(ix, _)| entries[*ix].id.as_str())
            .collect()
    }

    #[test]
    fn letters_must_come_in_order() {
        assert_eq!(
            fuzzy("fl", "feat/login").map(|m| m.positions),
            Some(vec![0, 5])
        );
        assert_eq!(fuzzy("lf", "feat/login"), None);
        assert!(fuzzy("PULL", "Pull").is_some());
        assert_eq!(fuzzy("", "x"), Some(Match::default()));
        assert_eq!(
            fuzzy("提 图", "搜提交图").map(|m| m.positions),
            Some(vec![1, 3])
        );
    }

    #[test]
    fn word_starts_and_runs_score_higher() {
        assert!(score("fl", "feat/login") > score("fl", "afxlx"));
        assert!(score("lf", "loginForm") > score("lf", "alfa"));
        assert!(score("log", "login") > score("log", "lxoxg"));
    }

    #[test]
    fn what_is_on_screen_beats_keywords_and_group_names() {
        let mut settings = entry(Group::Command, "设置");
        settings.keywords = "settings";
        let list = [
            settings,
            entry(Group::Branch, "settings-page"),
            entry(Group::Branch, "feat/login"),
            entry(Group::Repo, "login-service"),
        ];
        assert_eq!(
            found(&list, "settings", &[]),
            ["Branch:settings-page", "Command:设置"]
        );
        assert_eq!(found(&list, "分支 log", &[]), ["Branch:feat/login"]);
        assert!(found(&list, "zzz", &[]).is_empty());
    }

    #[test]
    fn ties_go_to_recent_then_to_group_order() {
        let list = [
            entry(Group::Command, "main"),
            entry(Group::Worktree, "main"),
            entry(Group::Branch, "main"),
            entry(Group::Repo, "main"),
        ];
        assert_eq!(
            found(&list, "main", &[]),
            ["Repo:main", "Branch:main", "Worktree:main", "Command:main"]
        );
        assert_eq!(found(&list, "main", &["Worktree:main"])[0], "Worktree:main");
    }

    #[test]
    fn an_empty_query_shows_a_few_of_each_group_and_recent_ones_first() {
        let mut list: Vec<_> = (0..9)
            .map(|n| entry(Group::Branch, &format!("b{n}")))
            .collect();
        list.push(entry(Group::Command, "Pull"));
        let shown = found(&list, " ", &["Branch:b8"]);
        assert_eq!(shown.len(), PER_GROUP + 1);
        assert_eq!(shown[0], "Branch:b8");
        assert!(shown.contains(&"Command:Pull"));
        let many: Vec<_> = (0..99)
            .map(|n| entry(Group::Branch, &format!("b{n}")))
            .collect();
        assert_eq!(found(&many, "b", &[]).len(), LIMIT);
    }

    #[test]
    fn used_entries_move_to_the_front_once() {
        let mut recent = vec!["a".to_string(), "b".to_string()];
        touch(&mut recent, "b");
        assert_eq!(recent, ["b", "a"]);
        (0..30).for_each(|n| touch(&mut recent, &n.to_string()));
        assert_eq!(recent.len(), 20);
    }

    #[test]
    fn repos_are_listed_once_and_missing_ones_are_left_out() {
        let recent = |path: &str, exists| RecentRepo {
            path: path.to_string(),
            exists,
        };
        let recent = [
            recent("/w/a/", true),
            recent("/w/gone", false),
            recent("/w/c", true),
        ];
        let list = repo_entries(&["/w/a", "/w/b"], Some(1), &recent);
        let got: Vec<_> = list
            .iter()
            .map(|e| (e.label.as_str(), e.detail.as_str()))
            .collect();
        assert_eq!(got, [("a", "已打开"), ("b", "当前"), ("c", "最近")]);
        assert_eq!(basename("C:\\x\\repo\\"), "repo");
        assert_eq!(basename("/"), "/");
    }

    fn entries(caps: Capabilities, busy: bool) -> Vec<Entry> {
        entries_with(caps, busy, None)
    }

    fn entries_with(caps: Capabilities, busy: bool, svn: Option<bool>) -> Vec<Entry> {
        let refs = [
            pointer("refs/heads/main", "c1", "branch"),
            pointer("refs/heads/feat/x", "c1", "branch"),
            pointer("refs/remotes/origin/HEAD", "c1", "remote"),
            pointer("refs/remotes/origin/feat/y", "c1", "remote"),
            pointer("refs/tags/v1", "c1", "tag"),
        ];
        let trees = [
            worktree("repo", "main", "c1"),
            worktree("wt-x", "feat/x", "c1"),
        ];
        let command = CustomCommand {
            id: "same".into(),
            label: "工具".into(),
            program: "x".into(),
            args: Vec::new(),
            cwd: String::new(),
        };
        scope_entries(&Scope {
            refs: &refs,
            head: Some("main"),
            worktrees: &trees,
            path: &trees[0].path,
            caps,
            busy,
            svn,
            svn_check: None,
            svn_extend: None,
            unborn: false,
            commands: &[command.clone(), command],
        })
    }

    #[test]
    fn a_git_repo_offers_everything_but_where_you_already_are() {
        let list = entries(Capabilities::all(), false);
        let ids: Vec<_> = list.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids[..2], ["branch:feat/x", "remote:origin/feat/y"]);
        assert_eq!(list[2].group, Group::Worktree);
        assert_eq!(list[2].detail, "feat/x");
        for id in [
            "cmd:Pull",
            "cmd:Pull:ctrl",
            "custom:0:same",
            "custom:1:same",
        ] {
            assert!(ids.contains(&id), "{id}");
        }
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
    }

    #[test]
    fn a_running_sync_blocks_the_toolbar_entries_only() {
        let list = entries(Capabilities::all(), true);
        for e in &list {
            assert_eq!(
                e.blocked.is_some(),
                matches!(e.act, Act::Toolbar { .. }),
                "{}",
                e.id
            );
        }
    }

    #[test]
    fn svn_entries_are_only_for_svn_repos_and_wait_their_turn() {
        let svn = |svn| {
            let list = entries_with(Capabilities::all(), false, svn);
            let list = list.into_iter();
            let list = list.filter(|e| matches!(e.act, Act::SvnUpdate | Act::SvnGroupCommit));
            list.map(|e| e.blocked.is_some()).collect::<Vec<_>>()
        };
        assert!(svn(None).is_empty());
        assert_eq!(svn(Some(true)), [false, false]);
        assert_eq!(svn(Some(false)), [true, true]);
        let list = entries_with(Capabilities::all(), false, Some(false));
        // 它另有自己的原因，不跟着更新一起置灰
        let check = list.iter().find(|e| e.act == Act::SvnCheck).unwrap();
        assert_eq!(check.blocked, None);
        let list = entries_with(Capabilities::all(), false, None);
        assert!(!list.iter().any(|e| e.act == Act::SvnCheck));
    }

    /// 挂钩子不看基线跟没跟上：钩子坏了的时候更要能进去。
    #[test]
    fn extensions_wait_for_the_baseline_but_hooks_do_not() {
        let entries = |svn| {
            scope_entries(&Scope {
                refs: &[],
                head: None,
                worktrees: &[],
                path: "",
                caps: Capabilities::all(),
                busy: false,
                svn,
                svn_check: None,
                svn_extend: Some("先跟进"),
                unborn: false,
                commands: &[],
            })
        };
        let list = entries(Some(false));
        let blocked = |act: Act| list.iter().find(|e| e.act == act).unwrap().blocked;
        assert_eq!(blocked(Act::SvnExtend), Some("先跟进"));
        assert_eq!(blocked(Act::SvnHooks), None);
        let plain = entries(None);
        let any = |act: Act| plain.iter().any(|e| e.act == act);
        assert!(!any(Act::SvnExtend) && !any(Act::SvnHooks));
    }

    #[test]
    fn an_svn_repo_has_no_remote_or_worktree_entries() {
        let caps = Capabilities {
            vcs: "svn",
            worktrees: false,
            tags: false,
            remotes: false,
            pull_requests: false,
            cherry_pick: false,
            patches: false,
        };
        let list = entries(caps, false);
        assert!(!list.iter().any(|e| e.id.starts_with("remote:")));
        assert!(!list.iter().any(|e| e.group == Group::Worktree));
        assert!(!list.iter().any(|e| e.id == "cmd:Push"));
    }

    #[test]
    fn files_whose_name_matches_come_first() {
        let paths = ["map/readme.txt", "src/map.rs", "src/big-map.rs", "none"];
        let paths = paths.map(String::from);
        let names = |q| {
            let found = rank_files(&paths, q, Tab::Blame);
            found.into_iter().map(|(e, _)| e.label).collect::<Vec<_>>()
        };
        assert_eq!(
            names("map"),
            ["src/map.rs", "src/big-map.rs", "map/readme.txt"]
        );
        // 没输入时照原来的次序列
        assert_eq!(names(" ").len(), 4);
        let (entry, hit) = rank_files(&paths, "map", Tab::Blame).remove(0);
        assert_eq!(entry.act, Act::File(Tab::Blame, "src/map.rs".into()));
        assert_eq!(hit.positions, [4, 5, 6]);
    }

    #[test]
    fn files_cannot_be_picked_before_the_first_commit() {
        let blocked = |unborn| {
            let entries = scope_entries(&Scope {
                refs: &[],
                head: None,
                worktrees: &[],
                path: "repo",
                caps: Capabilities::all(),
                busy: false,
                svn: None,
                svn_check: None,
                svn_extend: None,
                unborn,
                commands: &[],
            });
            let hit = entries.iter().find(|e| e.act == Act::PickFile(Tab::Blame));
            hit.and_then(|e| e.blocked)
        };
        assert_eq!(blocked(true), Some("还没有提交"));
        assert_eq!(blocked(false), None);
    }
}
