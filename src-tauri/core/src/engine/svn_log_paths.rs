//! 提交图按路径搜索的 SVN 一侧：每个 revision 改了哪些文件（设计 `2026-11-30-graph-search-by-path-design.md` §4.3）。
//!
//! 缓存在 `<仓库根>/.git/mygitclient-svnpaths.json`，**与历史缓存 `mygitclient-svnlog.json` 分开**：
//! 历史缓存是打开仓库画图的唯一依据，往它的 `CachedRev` 里加字段就要升版本、旧文件整份作废，
//! 升级后第一次打开得联网重拉全部历史才画得出图。这份文件坏了只是「搜不到路径」。
//!
//! # 缓存存的是 SVN 仓库里的原始路径，不是换算后的本地路径
//!
//! 白名单会改、`svn update` 会带来新的 external：存换算后的结果的话，当时没落在任何单元下的路径
//! 已经丢了，以后单元变了也搜不到（独立 review 中危第 3 条）。所以存 `svn log -v` 给的仓库根相对路径，
//! 每次读的时候用**当前的**单元换算。
//!
//! 只在搜索时按需补拉，不改现有的历史拉取（设计 §10 第 4 条）。

use crate::engine::commit_paths::MAX_PATHS;
use crate::engine::svn_cli::run_svn;
use crate::engine::svn_tombstone::decode_url;
use crate::engine::svn_wc::WcIdentity;
use crate::engine::svn_xml::{parse_log, SvnLogEntry};
use crate::error::{GitError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 路径文件的格式版本。改变字段语义时 +1，旧文件整份作废。
const PATHS_VERSION: u32 = 1;

/// 一条 `svn log -v -c …` 最多带这么多个 revision：参数长度可控，一组失败只损失这一组。
pub const FETCH_CHUNK: usize = 100;

/// 一个 revision 在**本地仓库里**改了哪些路径。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevPaths {
    pub rev: u64,
    /// 仓库根相对、`/` 分隔，按字节排序、去重。
    pub paths: Vec<String>,
    pub truncated: bool,
}

/// 路径文件里的一条：`svn log -v` 原样给的仓库根相对路径（已解码，`/trunk/Code/A.cs`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPaths {
    pub svn_paths: Vec<String>,
    /// 原始路径超过上限时只存了前面那些。
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathsCache {
    pub version: u32,
    /// 仓库身份。对不上时整份作废：同一个目录重新 checkout 到别的仓库后，revision 号指向的是别的提交。
    pub uuid: String,
    pub revs: BTreeMap<u64, StoredPaths>,
}

impl PathsCache {
    pub fn new(uuid: &str) -> Self {
        Self {
            version: PATHS_VERSION,
            uuid: uuid.to_string(),
            revs: BTreeMap::new(),
        }
    }
}

pub fn paths_cache_path(repo_root: &str) -> PathBuf {
    Path::new(repo_root)
        .join(".git")
        .join("mygitclient-svnpaths.json")
}

/// 读路径文件。缺文件、坏 JSON、版本不认识、uuid 对不上都返回空的，永不报错——同历史缓存的
/// `read_cache`：一个加速用的文件不该让搜索报错。
pub fn read_paths_cache(repo_root: &str, uuid: &str) -> PathsCache {
    let fallback = PathsCache::new(uuid);
    let Ok(raw) = std::fs::read_to_string(paths_cache_path(repo_root)) else {
        return fallback;
    };
    let Ok(parsed) = serde_json::from_str::<PathsCache>(&raw) else {
        return fallback;
    };
    if parsed.version != PATHS_VERSION || !parsed.uuid.eq_ignore_ascii_case(uuid) {
        return fallback;
    }
    parsed
}

/// 原子写：同目录临时文件再 rename，形状同 `svn_log_cache::write_cache`。
pub fn write_paths_cache(repo_root: &str, cache: &PathsCache) -> Result<()> {
    let path = paths_cache_path(repo_root);
    let dir = path
        .parent()
        .ok_or_else(|| GitError::new("svn_paths_cache", "路径文件没有父目录"))?;
    let tmp = dir.join(format!(
        "mygitclient-svnpaths.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let bytes = serde_json::to_vec(cache)
        .map_err(|e| GitError::new("svn_paths_cache_encode", e.to_string()))?;
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// 「读-改-写」路径文件的进程内锁：搜索可能同时补两组，后写的不能把先写的盖掉。
/// 多个进程同时写最多丢一部分更新，文件不会坏（原子写），下次补拉时补回来。
fn cache_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

/// ASCII 大小写不敏感地去掉前缀（同 `svn_wc::unit_of` 的比较口径）。
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (s.len() >= n
        && s.is_char_boundary(n)
        && s.as_bytes()[..n].eq_ignore_ascii_case(prefix.as_bytes()))
    .then(|| &s[n..])
}

/// 一个单元在 SVN 仓库里的前缀（`/trunk/ProjA/Code`，仓库根本身是空串）与它的本地 `wc_root`。
///
/// `url` 和 `repos_root` 都是 `svn info` 给的**编码过的** URL，而 `svn log -v` 的路径是解码后的，
/// 两边都先解码再比，否则带中文或空格的路径永远对不上（设计 §10 第 3 条）。
pub(crate) fn unit_prefixes(units: &[WcIdentity], main_uuid: &str) -> Vec<(String, String)> {
    units
        .iter()
        // 跨仓库 external 的 revision 号属于另一个仓库，对不上图上的节点（设计 §2 非目标）
        .filter(|u| u.uuid.eq_ignore_ascii_case(main_uuid))
        .filter_map(|u| {
            let url = decode_url(u.url.trim_end_matches('/'))?;
            let root = decode_url(u.repos_root.trim_end_matches('/'))?;
            let rest = strip_prefix_ci(&url, &root)?;
            if !(rest.is_empty() || rest.starts_with('/')) {
                return None;
            }
            Some((rest.to_string(), u.wc_root.trim_matches('/').to_string()))
        })
        .collect()
}

/// 一个 `svn log -v` 路径在本地的位置，取最长匹配的单元前缀。单元根本身可能是空串；
/// 不在任何单元底下为 None。
pub(crate) fn to_local(prefixes: &[(String, String)], p: &str) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for (prefix, wc_root) in prefixes {
        let rest = if p.eq_ignore_ascii_case(prefix) {
            Some("")
        } else {
            strip_prefix_ci(p, &format!("{prefix}/"))
        };
        let Some(rest) = rest else { continue };
        if best.as_ref().is_some_and(|(len, _)| *len >= prefix.len()) {
            continue;
        }
        let rest = rest.trim_matches('/');
        let local = match (wc_root.is_empty(), rest.is_empty()) {
            (true, _) => rest.to_string(),
            (false, true) => wc_root.clone(),
            (false, false) => format!("{wc_root}/{rest}"),
        };
        best = Some((prefix.len(), local));
    }
    best.map(|(_, local)| local)
}

/// 把 `svn log -v` 给的仓库根相对路径换成本地仓库根相对路径。
///
/// 取**最长**匹配的单元前缀（嵌套 external 比外层具体）；不落在任何单元下的丢掉——图上本来只有
/// 这些单元的历史，留着只会让 `trunk` 这种词命中一切。结果去重、按字节排序，超过上限截断。
pub fn to_repo_paths(
    units: &[WcIdentity],
    main_uuid: &str,
    svn_paths: &[String],
) -> (Vec<String>, bool) {
    let prefixes = unit_prefixes(units, main_uuid);
    let mut out = BTreeSet::new();
    for p in svn_paths {
        if let Some(local) = to_local(&prefixes, p).filter(|l| !l.is_empty()) {
            out.insert(local);
        }
    }
    let truncated = out.len() > MAX_PATHS;
    (out.into_iter().take(MAX_PATHS).collect(), truncated)
}

/// 用当前的单元把存下的原始路径换算出来。
fn convert(units: &[WcIdentity], uuid: &str, rev: u64, stored: &StoredPaths) -> RevPaths {
    let (paths, truncated) = to_repo_paths(units, uuid, &stored.svn_paths);
    RevPaths {
        rev,
        paths,
        truncated: truncated || stored.truncated,
    }
}

/// 读路径文件里已有的那些 revision，**不联网**（`svn info` 只读工作副本）。没有的不在结果里。
pub fn read_log_paths(repo_root: &str, revs: &[u64]) -> Result<Vec<RevPaths>> {
    if revs.is_empty() {
        return Ok(Vec::new());
    }
    let units = crate::engine::svn_wc::units_cached(repo_root)?;
    let Some(main) = units.first() else {
        return Ok(Vec::new());
    };
    let cache = read_paths_cache(repo_root, &main.uuid);
    Ok(revs
        .iter()
        .filter_map(|r| {
            cache
                .revs
                .get(r)
                .map(|s| convert(&units, &main.uuid, *r, s))
        })
        .collect())
}

fn log_verbose(repo_root: &str, url: &str, list: &str) -> Result<Vec<SvnLogEntry>> {
    // target 不过 peg_safe：`svn log` 对 `URL@` 报 File not found（svn_log.rs 文件头）
    let xml = run_svn(repo_root, &["log", "-v", "--xml", "-c", list, "--", url])?;
    parse_log(&xml)
}

/// 一组 revision 从哪里拉到的，决定「没返回」能不能当成「没改过东西」。
enum Fetched {
    /// Repository Root 一条命令拿全了：没返回的 revision 确实没有改动。
    Complete(Vec<SvnLogEntry>),
    /// Root 读不了，逐个单元 URL 拉的，而且全部成功：没碰过任何单元的 revision 不返回，也算完整。
    AllUnits(Vec<SvnLogEntry>),
    /// 有单元 URL 失败了：拿到的是一部分。这一组不落盘，免得把残缺的结果永久记下。
    Partial(Vec<SvnLogEntry>),
}

fn fetch_chunk(
    repo_root: &str,
    repos_root: &str,
    root_ok: bool,
    unit_urls: &[String],
    list: &str,
) -> Result<Fetched> {
    let mut root_err = None;
    if root_ok {
        match log_verbose(repo_root, repos_root, list) {
            Ok(e) => return Ok(Fetched::Complete(e)),
            Err(e) => root_err = Some(e),
        }
    }
    let mut acc = Vec::new();
    let (mut ok, mut last_err) = (0usize, root_err);
    for url in unit_urls {
        match log_verbose(repo_root, url, list) {
            Ok(e) => {
                ok += 1;
                acc.extend(e);
            }
            Err(e) => last_err = Some(e),
        }
    }
    match (ok, last_err) {
        (0, Some(e)) => Err(e),
        (0, None) => Err(GitError::new(
            "svn_log_no_working_copy",
            "没有可以拉改动文件的工作副本。",
        )),
        (n, _) if n == unit_urls.len() => Ok(Fetched::AllUnits(acc)),
        _ => Ok(Fetched::Partial(acc)),
    }
}

/// 从服务器补拉这些 revision 的改动路径，写进路径文件，返回 HEAD 以内每个请求的 revision 一条。
///
/// **走网络**。先打 Repository Root（同 `svn_log::fetch_anchor`）：一条命令覆盖所有单元，路径在 HEAD
/// 被删也不影响。Root 读不了（authz 只放行子目录）时，HEAD 和改动都改从逐个同仓库单元的 URL 拿——
/// 没碰过某个 URL 的 revision 不列出、不报错（设计 §3 实测）。
///
/// 拿全了的组里，请求了但没返回的 revision 记成空列表，下次不再补；有单元失败的组只返回、不落盘。
/// 路径文件写不进去只记日志：数据已经拉到了，这次搜索照样能用（独立 review 中危第 4 条）。
pub fn fetch_log_paths(repo_root: &str, revs: &[u64]) -> Result<Vec<RevPaths>> {
    if revs.is_empty() {
        return Ok(Vec::new());
    }
    let units = crate::engine::svn_wc::units_cached(repo_root)?;
    let Some(main) = units.first() else {
        return Err(GitError::new(
            "svn_log_no_working_copy",
            "白名单没有覆盖到任何工作副本，拉不了改动文件。",
        ));
    };
    let uuid = main.uuid.clone();
    let repos_root = main.repos_root.trim_end_matches('/').to_string();
    let mut unit_urls: Vec<String> = Vec::new();
    for u in units.iter().filter(|u| u.uuid.eq_ignore_ascii_case(&uuid)) {
        let url = u.url.trim_end_matches('/').to_string();
        if !unit_urls.iter().any(|x| x.eq_ignore_ascii_case(&url)) {
            unit_urls.push(url);
        }
    }

    // 高于 HEAD 的一个 revision 会让整条命令 `No such revision`，先滤掉。Root 读不了时取各单元
    // HEAD 的最大值（同一个仓库，HEAD 本来就是同一个数；拿不到的单元跳过）
    let (head, root_ok) = match crate::engine::svn_log::head_revision(repo_root, &repos_root) {
        Ok(h) => (h, true),
        Err(root_err) => {
            let best = unit_urls
                .iter()
                .filter_map(|u| crate::engine::svn_log::head_revision(repo_root, u).ok())
                .max();
            match best {
                Some(h) => (h, false),
                None => return Err(root_err),
            }
        }
    };
    let mut want: Vec<u64> = revs
        .iter()
        .copied()
        .filter(|r| (1..=head).contains(r))
        .collect();
    want.sort_unstable_by(|a, b| b.cmp(a));
    want.dedup();

    let mut out: Vec<RevPaths> = Vec::new();
    let mut keep: Vec<(u64, StoredPaths)> = Vec::new();
    for chunk in want.chunks(FETCH_CHUNK) {
        let list = chunk
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let fetched = match fetch_chunk(repo_root, &repos_root, root_ok, &unit_urls, &list) {
            Ok(f) => f,
            Err(e) => {
                // 已经补到的先存下，再报这一组的错
                store(repo_root, &uuid, &keep);
                return Err(e);
            }
        };
        let (entries, complete) = match fetched {
            Fetched::Complete(e) | Fetched::AllUnits(e) => (e, true),
            Fetched::Partial(e) => (e, false),
        };
        for rev in chunk {
            let mut raw: Vec<String> = entries
                .iter()
                .filter(|e| e.revision == *rev)
                .flat_map(|e| e.paths.iter().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let truncated = raw.len() > MAX_PATHS;
            raw.truncate(MAX_PATHS);
            let stored = StoredPaths {
                svn_paths: raw,
                truncated,
            };
            out.push(convert(&units, &uuid, *rev, &stored));
            if complete {
                keep.push((*rev, stored));
            }
        }
    }
    store(repo_root, &uuid, &keep);
    Ok(out)
}

/// 把补到的写进路径文件。失败只记日志，不让整次补拉失败。
fn store(repo_root: &str, uuid: &str, got: &[(u64, StoredPaths)]) {
    if got.is_empty() {
        return;
    }
    let _guard = cache_lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut cache = read_paths_cache(repo_root, uuid);
    for (rev, stored) in got {
        cache.revs.insert(*rev, stored.clone());
    }
    if let Err(e) = write_paths_cache(repo_root, &cache) {
        log::warn!("SVN 改动文件缓存没写进去，下次搜索要重新补：{}", e.message);
    }
}
