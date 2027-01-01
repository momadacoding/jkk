//! 直接从 SVN 服务器读一个 revision 改了什么，给本机没有记下基线的 revision 用。
//!
//! 分两步：[`svn_rev_changes`] 只问改了哪些文件（`svn log -v -c N`，一条命令），点开哪个文件再用
//! [`svn_rev_change_diff`] 读它两侧的内容。一个 revision 可能改了几千个文件，一次全读等不起。
//!
//! 与按基线算的改动不同，这里列的是 SVN 管的**全部**文件，git 不管的也在内。revision 提交之后不会再变，
//! 列文件问到的回答存在硬盘上（[`super::svn_rev_cache`]），文件内容只在进程内缓存。只读：不碰工作副本，也不往 `.git/objects` 里写东西。
//!
//! # 目录级的操作要再问一次
//!
//! 删掉、复制一个目录时 `svn log -v` 只有目录那一行，里面的文件一个都不列。这些目录用 `svn ls -R`
//! 列出来，不然「删掉整个模块」看上去就是什么都没改。没有复制来源的新目录不用：里面的文件各有一行。

use crate::engine::diff::{DiffData, DiffViewOptions, FileDiff};
use crate::engine::svn_cli::{chunk_targets, MAX_TARGETS_CMDLINE};
use crate::engine::svn_file_history::{diff_contents, svn_cat, svn_text_cached};
use crate::engine::svn_log_paths::{to_local, unit_prefixes};
use crate::engine::svn_rev_cache::RevAnswers;
use crate::engine::svn_tombstone::encode_url_path;
use crate::engine::svn_xml::{
    parse_info_is_dir, parse_largest_size, parse_lists, parse_log_changes, SvnListResult,
    SvnPathChange,
};
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Bound;

/// 两侧有一侧超过这个大小就不下载：SVN 里常有几百 MB 的美术文件，点到它不该等半天、占掉同样多的内存。
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// SVN 里某个 revision 的某个路径（仓库根相对、已解码）。
#[derive(Debug, Clone, PartialEq)]
pub struct SvnSide {
    pub path: String,
    pub rev: u64,
}

/// 一个文件两侧各在哪里。新增没有 `old`，删除没有 `new`。
#[derive(Debug, Clone, PartialEq)]
pub struct SvnFileSides {
    pub old: Option<SvnSide>,
    pub new: Option<SvnSide>,
    /// 服务器说内容没变：只改了 SVN 属性，或者原样改名、复制。
    pub same_text: bool,
}

/// 一个 revision 改的文件。
#[derive(Debug, Clone)]
pub struct SvnRevChanges {
    pub rev: u64,
    /// 只列了文件（`summary_only`），路径是本地仓库根相对的。
    pub data: DiffData,
    /// 与 `data.files` 一一对应。
    pub sides: Vec<SvnFileSides>,
    /// 改在这个工作副本管的目录之外的有几处（目录算一处）。
    pub outside: usize,
    /// 只动了目录本身的有几处：新建空目录、改目录的属性。
    pub dirs: usize,
    /// 服务器没有给出任何路径：你没有读权限。
    pub hidden: bool,
    uuid: String,
    repos_root: String,
}

/// 点开一个文件看到的。
#[derive(Debug, Clone)]
pub enum SvnFileChange {
    Diff(DiffData),
    /// 内容没变，没有去下载
    SameText,
    /// 超过 [`MAX_FILE_BYTES`]，没有下载。里面是字节数
    TooLarge(u64),
}

/// 问服务器这个 revision 改了哪些文件。**走网络**，除非以前问过。
pub fn svn_rev_changes(repo: &str, rev: u64) -> Result<SvnRevChanges> {
    let units = crate::engine::svn_wc::units_cached(repo)?;
    let main = units.first().ok_or_else(|| {
        GitError::new(
            "svn_log_no_working_copy",
            "白名单没有覆盖到任何工作副本，读不了 SVN 的改动。",
        )
    })?;
    let uuid = main.uuid.clone();
    let repos_root = main.repos_root.trim_end_matches('/').to_string();
    let urls: Vec<&str> = units
        .iter()
        .filter(|u| u.uuid.eq_ignore_ascii_case(&uuid))
        .map(|u| u.url.trim_end_matches('/'))
        .collect();
    let answers = RevAnswers::load(repo, &uuid, rev);
    let changes = log_changes(&answers, &repos_root, &urls, rev)?;
    let prefixes = unit_prefixes(&units, &uuid);

    let hidden = changes.as_ref().is_some_and(Vec::is_empty);
    let changes = changes.unwrap_or_default();
    let was_dir = replaced_dirs(&answers, &repos_root, &changes, &prefixes, rev)?;
    let (listed, outside, dirs) = list_dirs(&changes, &was_dir, &prefixes, rev, |targets| {
        ls_files(&answers, &repos_root, targets)
    })?;
    answers.save();
    let (files, sides) = pair_up(&changes, &was_dir, listed, &prefixes, rev);
    Ok(SvnRevChanges {
        rev,
        data: DiffData {
            files,
            context_narrowed: false,
            summary_only: true,
        },
        sides,
        outside,
        dirs,
        hidden,
        uuid,
        repos_root,
    })
}

/// 读其中一个文件的改动。**走网络**，除非刚读过。
pub fn svn_rev_change_diff(
    repo: &str,
    changes: &SvnRevChanges,
    path: &str,
    view: &DiffViewOptions,
) -> Result<SvnFileChange> {
    let found = changes.data.files.iter().position(|f| f.path == path);
    let Some((file, sides)) = found.and_then(|i| {
        let file = changes.data.files.get(i)?;
        Some((file, changes.sides.get(i)?))
    }) else {
        return Err(GitError::new(
            "svn_path_missing",
            format!("r{} 没有改 {path}", changes.rev),
        ));
    };
    if sides.same_text {
        return Ok(SvnFileChange::SameText);
    }
    let url = |s: &SvnSide| (side_url(&changes.repos_root, s), s.rev);
    let (old, new) = (sides.old.as_ref().map(url), sides.new.as_ref().map(url));

    let targets: Vec<&str> = [&old, &new]
        .into_iter()
        .flatten()
        .map(|(u, _)| u.as_str())
        .collect();
    let mut args = vec!["ls", "--xml", "--"];
    args.extend(&targets);
    let size = parse_largest_size(&svn_text_cached(repo, &changes.uuid, &args)?)?;
    if size > MAX_FILE_BYTES {
        return Ok(SvnFileChange::TooLarge(size));
    }

    let cat = |side: &Option<(String, u64)>| {
        side.as_ref()
            .map(|(url, rev)| svn_cat(repo, &changes.uuid, url, *rev))
            .transpose()
    };
    // 两侧各要问一次服务器，一起问省一半时间
    let (old, new) = std::thread::scope(|s| {
        let old = s.spawn(|| cat(&old));
        let new = cat(&new);
        let old = old
            .join()
            .unwrap_or_else(|_| Err(GitError::new("svn_cli", "读旧版本时出错")));
        (old, new)
    });
    let mut data = diff_contents(repo, path, old?.as_deref(), new?.as_deref(), view)?;
    // 两侧放在同一个路径上比的，改名、复制要补回来
    for f in &mut data.files {
        f.status.clone_from(&file.status);
        f.old_path.clone_from(&file.old_path);
    }
    Ok(SvnFileChange::Diff(data))
}

fn side_url(repos_root: &str, side: &SvnSide) -> String {
    format!("{repos_root}{}@{}", encode_url_path(&side.path), side.rev)
}

/// 先问仓库根：一条命令，路径后来被删了也不影响。根读不了（只放行了子目录）时逐个问各单元，
/// 有一个返回了就够：`svn log -v` 给的是这个 revision 改的全部路径，不只是所问的那个目录里的。
///
/// `None` = 这个 revision 没有碰过能读的任何单元。
fn log_changes(
    answers: &RevAnswers<'_>,
    repos_root: &str,
    unit_urls: &[&str],
    rev: u64,
) -> Result<Option<Vec<SvnPathChange>>> {
    let rev = rev.to_string();
    // 路径里的 @ 会被当成 peg，所以总是写明
    let target = |url: &str| format!("{url}@HEAD");
    // 以前问过哪个就用哪个：根读不了的服务器上存的是单元的回答，不该每次先去根那里碰一次壁
    for url in std::iter::once(&repos_root).chain(unit_urls) {
        let target = target(url);
        if let Some(xml) = answers.stored(&["log", "-v", "--xml", "-c", &rev, "--", &target]) {
            return parse_log_changes(&xml);
        }
    }
    let ask = |url: &str| -> Result<Option<Vec<SvnPathChange>>> {
        let target = target(url);
        let args = ["log", "-v", "--xml", "-c", &rev, "--", &target];
        let xml = answers.ask(&args)?;
        let found = parse_log_changes(&xml)?;
        // 一个路径都没给，多半是没有读权限：以后可能会有，不能记一辈子
        if found.as_ref().is_some_and(|f| !f.is_empty()) {
            answers.keep(&args, &xml);
        }
        Ok(found)
    };
    let mut failed = match ask(repos_root) {
        Ok(found) => return Ok(found),
        Err(e) => e,
    };
    // 连不上时再问别的地址也是连不上，只会让人多等几个超时
    if failed.code == "svn_unreachable" {
        return Err(failed);
    }
    let mut answered = 0;
    for url in unit_urls {
        match ask(url) {
            Ok(Some(found)) => return Ok(Some(found)),
            Ok(None) => answered += 1,
            Err(e) => failed = e,
        }
    }
    if !unit_urls.is_empty() && answered == unit_urls.len() {
        Ok(None)
    } else {
        Err(failed)
    }
}

/// 一条命令带上许多 target；命令行放不下时分几条。每条命令一份输出。
fn ask_all(answers: &RevAnswers<'_>, head: &[&str], urls: &[String]) -> Result<Vec<String>> {
    chunk_targets(head, urls, MAX_TARGETS_CMDLINE)
        .into_iter()
        .map(|batch| {
            let mut args = head.to_vec();
            args.extend(batch.iter().map(String::as_str));
            let text = answers.ask(&args)?;
            answers.keep(&args, &text);
            Ok(text)
        })
        .collect()
}

/// 被原地换掉（`R`）的路径原来是不是目录。日志里只有换上来的那个是什么。
fn replaced_dirs(
    answers: &RevAnswers<'_>,
    repos_root: &str,
    changes: &[SvnPathChange],
    prefixes: &[(String, String)],
    rev: u64,
) -> Result<HashMap<String, bool>> {
    let paths: Vec<&str> = changes
        .iter()
        .filter(|c| c.action == 'R' && to_local(prefixes, &c.path).is_some())
        .map(|c| c.path.as_str())
        .filter(|p| {
            !changes
                .iter()
                .any(|d| created_dir(d) && is_under(p, &d.path))
        })
        .collect();
    let before = |p: &&str| {
        let path = p.to_string();
        side_url(repos_root, &SvnSide { path, rev: rev - 1 })
    };
    let urls: Vec<String> = paths.iter().map(before).collect();
    let mut kinds = Vec::new();
    for xml in ask_all(answers, &["info", "--xml", "--"], &urls)? {
        kinds.extend(parse_info_is_dir(&xml)?);
    }
    if kinds.len() != paths.len() {
        return Err(GitError::new("svn_xml", "svn info 的结果数和问的对不上"));
    }
    Ok(paths.iter().map(|p| p.to_string()).zip(kinds).collect())
}

fn created_dir(c: &SvnPathChange) -> bool {
    c.dir && matches!(c.action, 'A' | 'R')
}

/// 几个目录各自的全部文件，路径是仓库根相对的。
fn ls_files(
    answers: &RevAnswers<'_>,
    repos_root: &str,
    targets: &[SvnSide],
) -> Result<Vec<Vec<String>>> {
    let urls: Vec<String> = targets.iter().map(|t| side_url(repos_root, t)).collect();
    let one = |url: &str| -> Result<Vec<SvnListResult>> {
        let args = ["ls", "-R", "--xml", "--", url];
        let xml = match answers.ask(&args) {
            // 复制的是上级目录、而来源那时还没有这个单元：那里就是什么都没有。记成空的，下次不再问
            Err(e) if e.code == "svn_path_missing" => String::new(),
            answer => answer?,
        };
        answers.keep(&args, &xml);
        if xml.is_empty() {
            return Ok(vec![SvnListResult {
                base: String::new(),
                entries: Vec::new(),
            }]);
        }
        parse_lists(&xml)
    };
    let each = || -> Result<Vec<SvnListResult>> {
        let lists: Result<Vec<_>> = urls.iter().map(|u| one(u)).collect();
        Ok(lists?.concat())
    };
    // 上次是逐个问的，就不用再拿整条命令去碰一次
    let known = |u: &String| answers.stored(&["ls", "-R", "--xml", "--", u]).is_some();
    let lists = if urls.iter().all(known) {
        each()?
    } else {
        match ask_all(answers, &["ls", "-R", "--xml", "--"], &urls) {
            Ok(outputs) => {
                let lists: Result<Vec<_>> = outputs.iter().map(|x| parse_lists(x)).collect();
                lists?.concat()
            }
            // 有一个不在，整条命令就算失败
            Err(e) if e.code == "svn_path_missing" => each()?,
            Err(e) => return Err(e),
        }
    };
    if lists.len() != targets.len() {
        return Err(GitError::new("svn_xml", "svn ls 列出的目录数和问的对不上"));
    }
    let in_dir = |(t, list): (&SvnSide, SvnListResult)| {
        let files = list.entries.into_iter().filter(|e| e.kind == "file");
        files.map(|e| format!("{}/{}", t.path, e.name)).collect()
    };
    Ok(targets.iter().zip(lists).map(in_dir).collect())
}

/// 只在一侧存在、`svn log` 里没有逐个写出来的文件。
#[derive(Default)]
struct Listed {
    /// 复制来的目录里的
    new: Vec<String>,
    /// 删掉的目录里的
    old: Vec<String>,
}

fn is_under(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// 列出被整个复制、删掉的目录里的文件，顺便数出改在外面的和只动了目录的。
fn list_dirs(
    changes: &[SvnPathChange],
    was_dir: &HashMap<String, bool>,
    prefixes: &[(String, String)],
    rev: u64,
    ls: impl FnOnce(&[SvnSide]) -> Result<Vec<Vec<String>>>,
) -> Result<(Listed, usize, usize)> {
    let created: Vec<&str> = changes
        .iter()
        .filter(|c| created_dir(c))
        .map(|c| c.path.as_str())
        .collect();
    let logged: BTreeSet<&str> = changes.iter().map(|c| c.path.as_str()).collect();
    // 里面有没有逐个写出来的。`dir/` 之后的第一个就是它里面的，只要有的话
    let spelled_out = |dir: &str| {
        let inside = format!("{dir}/");
        let mut next = logged.range::<str, _>((Bound::Included(inside.as_str()), Bound::Unbounded));
        next.next().is_some_and(|p| p.starts_with(&inside))
    };
    let (mut new, mut old) = (BTreeSet::new(), BTreeSet::new());
    let (mut outside, mut dirs) = (0, 0);
    for c in changes {
        let inside = to_local(prefixes, &c.path).is_some();
        let removed = matches!(c.action, 'D' | 'R')
            // 复制过来之后又删掉的子目录：前一个 revision 里没有它
            && !created.iter().any(|d| is_under(&c.path, d));
        // 来源没有读权限时，服务器连「是复制来的」都不说，只剩光秃秃的一个新目录
        let copied = created_dir(c) && (c.copy_from.is_some() || !spelled_out(&c.path));
        let held_files = removed && was_dir.get(&c.path).copied().unwrap_or(c.dir);
        // 动的可能是单元的上级目录，那就只列单元那一截
        let mut scopes: Vec<&str> = prefixes
            .iter()
            .map(|(p, _)| p.as_str())
            .filter(|p| (c.dir || held_files) && is_under(p, &c.path))
            .collect();
        if inside {
            scopes.push(&c.path);
        }
        if scopes.is_empty() {
            outside += 1;
        } else if c.dir && !removed && c.copy_from.is_none() && c.action != 'D' {
            dirs += usize::from(inside);
        }
        let scopes = scopes.iter().map(|s| s.to_string());
        if held_files {
            old.extend(scopes.clone());
        }
        if copied {
            new.extend(scopes);
        }
    }
    // 前后两侧都列：同一个目录既删又建时，两侧的清单不一样
    let side = |rev| move |path: String| SvnSide { path, rev };
    let split = new.len();
    let targets: Vec<SvnSide> = new
        .into_iter()
        .map(side(rev))
        .chain(old.into_iter().map(side(rev - 1)))
        .collect();
    let mut found = if targets.is_empty() {
        Vec::new()
    } else {
        ls(&targets)?
    };
    let old = found.split_off(split.min(found.len())).concat();
    let listed = Listed {
        new: found.concat(),
        old,
    };
    Ok((listed, outside, dirs))
}

/// 这个路径的内容从哪里来：往上找最近一个新建 / 复制的上级。都没有就是原地的前一个 revision。
enum Origin {
    Created,
    Copied(SvnSide),
    Before,
}

fn origin(by_path: &HashMap<&str, &SvnPathChange>, path: &str) -> Origin {
    let mut at = path;
    loop {
        if let Some(c) = by_path.get(at).filter(|c| matches!(c.action, 'A' | 'R')) {
            return match &c.copy_from {
                Some((from, rev)) => Origin::Copied(SvnSide {
                    path: format!("{from}{}", &path[at.len()..]),
                    rev: *rev,
                }),
                None => Origin::Created,
            };
        }
        match at.rfind('/') {
            Some(i) if i > 0 => at = &at[..i],
            _ => return Origin::Before,
        }
    }
}

/// 把两侧的文件配成对，认出改名，换成本地路径。
fn pair_up(
    changes: &[SvnPathChange],
    was_dir: &HashMap<String, bool>,
    listed: Listed,
    prefixes: &[(String, String)],
    rev: u64,
) -> (Vec<FileDiff>, Vec<SvnFileSides>) {
    let by_path: HashMap<&str, &SvnPathChange> =
        changes.iter().map(|c| (c.path.as_str(), c)).collect();
    let mut new: BTreeSet<&str> = listed.new.iter().map(String::as_str).collect();
    let mut old: BTreeSet<&str> = listed.old.iter().map(String::as_str).collect();
    for c in changes {
        if c.action != 'D' && !c.dir {
            new.insert(&c.path);
        }
        // 原来是不是文件：换掉的另外问过，别的看这一行自己
        if was_dir.get(&c.path).copied().unwrap_or(c.dir) {
            continue;
        }
        let created_above = !matches!(
            c.path
                .rfind('/')
                .map_or(Origin::Before, |i| origin(&by_path, &c.path[..i])),
            Origin::Before
        );
        if matches!(c.action, 'D' | 'R') && !created_above {
            old.insert(&c.path);
        }
    }
    // 复制、移到 jkk 不管的目录里的，不该来认领来源：对这边来说来源就是删掉了
    new.retain(|p| to_local(prefixes, p).is_some_and(|l| !l.is_empty()));
    let was_here = old;
    let gone = |path: &str| {
        let mut at = Some(path);
        while let Some(p) = at {
            let change = by_path.get(p);
            if change.is_some_and(|c| matches!(c.action, 'D' | 'R')) {
                return true;
            }
            at = p.rfind('/').map(|i| &p[..i]);
        }
        false
    };

    let mut moved: BTreeSet<String> = BTreeSet::new();
    let mut out: BTreeMap<String, (FileDiff, SvnFileSides)> = BTreeMap::new();
    let mut put = |path: &str, status: &str, sides: SvnFileSides| {
        let Some(local) = to_local(prefixes, path).filter(|l| !l.is_empty()) else {
            return;
        };
        // 改名前的位置可能不在这个工作副本里，那就写 SVN 里的路径
        let old_path = sides
            .old
            .as_ref()
            .filter(|_| matches!(status, "renamed" | "copied"))
            .map(|o| to_local(prefixes, &o.path).unwrap_or_else(|| o.path.clone()));
        let file = FileDiff {
            path: local.clone(),
            status: status.to_string(),
            old_path,
            binary: false,
            hunks: Vec::new(),
        };
        out.insert(local, (file, sides));
    };
    let at = |path: &str, rev| SvnSide {
        path: path.to_string(),
        rev,
    };
    for &path in &new {
        let change = by_path.get(path);
        // 复制目录带来、没有单独写出来的，内容就是来源的原样
        let same_text = change.map_or(Some(true), |c| c.text_mods.map(|t| !t)) == Some(true);
        let (status, old, same_text) = match origin(&by_path, path) {
            // 删掉又新建：和原来那份比，才看得出改了什么
            _ if was_here.contains(path) => ("modified", Some(at(path, rev - 1)), false),
            Origin::Before => ("modified", Some(at(path, rev - 1)), same_text),
            // 空文件没有内容改动，照样是新增
            Origin::Created => ("added", None, false),
            Origin::Copied(from) => {
                let renamed = gone(&from.path) && moved.insert(from.path.clone());
                let status = if renamed { "renamed" } else { "copied" };
                (status, Some(from), same_text)
            }
        };
        let sides = SvnFileSides {
            old,
            new: Some(at(path, rev)),
            same_text,
        };
        put(path, status, sides);
    }
    for &path in was_here
        .iter()
        .filter(|p| !new.contains(**p) && !moved.contains(**p))
    {
        let sides = SvnFileSides {
            old: Some(at(path, rev - 1)),
            new: None,
            same_text: false,
        };
        put(path, "deleted", sides);
    }
    out.into_values().unzip()
}
