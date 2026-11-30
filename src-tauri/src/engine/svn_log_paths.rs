//! 提交图按路径搜索的 SVN 一侧：每个 revision 改了哪些文件（设计 `2026-11-30-graph-search-by-path-design.md` §4.3）。
//!
//! 缓存在 `<仓库根>/.git/mygitclient-svnpaths.json`，**与历史缓存 `mygitclient-svnlog.json` 分开**：
//! 历史缓存是打开仓库画图的唯一依据，往它的 `CachedRev` 里加字段就要升版本、旧文件整份作废，
//! 升级后第一次打开得联网重拉全部历史才画得出图。这份文件坏了只是「搜不到路径」。
//!
//! 只在搜索时按需补拉，不改现有的历史拉取（设计 §10 第 4 条）。

use crate::engine::commit_paths::MAX_PATHS;
use crate::engine::svn_cli::run_svn;
use crate::engine::svn_tombstone::decode_url;
use crate::engine::svn_wc::WcIdentity;
use crate::engine::svn_xml::parse_log;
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPaths {
    pub paths: Vec<String>,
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

/// 一个单元在 SVN 仓库里的前缀（`/trunk/Client/Code`，仓库根本身是空串）与它的本地 `wc_root`。
///
/// `url` 和 `repos_root` 都是 `svn info` 给的**编码过的** URL，而 `svn log -v` 的路径是解码后的，
/// 两边都先解码再比，否则带中文或空格的路径永远对不上（设计 §10 第 3 条）。
fn unit_prefixes(units: &[WcIdentity], main_uuid: &str) -> Vec<(String, String)> {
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
        let mut best: Option<(usize, String)> = None;
        for (prefix, wc_root) in &prefixes {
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
        if let Some((_, local)) = best.filter(|(_, l)| !l.is_empty()) {
            out.insert(local);
        }
    }
    let truncated = out.len() > MAX_PATHS;
    (out.into_iter().take(MAX_PATHS).collect(), truncated)
}

fn main_unit(units: &[WcIdentity]) -> Option<&WcIdentity> {
    units.first()
}

/// 读路径文件里已有的那些 revision，**不联网**（`svn info` 只读工作副本）。没有的不在结果里。
pub fn read_log_paths(repo_root: &str, revs: &[u64]) -> Result<Vec<RevPaths>> {
    if revs.is_empty() {
        return Ok(Vec::new());
    }
    let units = crate::engine::svn_wc::units_cached(repo_root)?;
    let Some(main) = main_unit(&units) else {
        return Ok(Vec::new());
    };
    let cache = read_paths_cache(repo_root, &main.uuid);
    Ok(revs
        .iter()
        .filter_map(|r| {
            cache.revs.get(r).map(|s| RevPaths {
                rev: *r,
                paths: s.paths.clone(),
                truncated: s.truncated,
            })
        })
        .collect())
}

fn log_verbose(
    repo_root: &str,
    url: &str,
    list: &str,
) -> Result<Vec<crate::engine::svn_xml::SvnLogEntry>> {
    // target 不过 peg_safe：`svn log` 对 `URL@` 报 File not found（svn_log.rs 文件头）
    let xml = run_svn(repo_root, &["log", "-v", "--xml", "-c", list, "--", url])?;
    parse_log(&xml)
}

/// 从服务器补拉这些 revision 的改动路径，写进路径文件，返回 HEAD 以内每个请求的 revision 一条。
///
/// **走网络**。打给 Repository Root（同 `svn_log::fetch_anchor`）：一条命令覆盖所有单元，路径在 HEAD
/// 被删也不影响。Root 读不了（报错）时退回逐个同仓库单元的 URL，合并结果——没碰过某个 URL 的
/// revision 不列出、不报错（设计 §3 实测）。请求了但哪里都没返回的 revision 记成空列表，下次不再补。
pub fn fetch_log_paths(repo_root: &str, revs: &[u64]) -> Result<Vec<RevPaths>> {
    if revs.is_empty() {
        return Ok(Vec::new());
    }
    let units = crate::engine::svn_wc::units_cached(repo_root)?;
    let Some(main) = main_unit(&units) else {
        return Err(GitError::new(
            "svn_log_no_working_copy",
            "白名单没有覆盖到任何工作副本，拉不了改动文件。",
        ));
    };
    let uuid = main.uuid.clone();
    let repos_root = main.repos_root.trim_end_matches('/').to_string();
    // 高于 HEAD 的一个 revision 会让整条命令 `No such revision`，先滤掉
    let head = crate::engine::svn_log::head_revision(repo_root, &repos_root)?;
    let mut want: Vec<u64> = revs
        .iter()
        .copied()
        .filter(|r| (1..=head).contains(r))
        .collect();
    want.sort_unstable_by(|a, b| b.cmp(a));
    want.dedup();

    let mut fallback_urls: Vec<String> = Vec::new();
    for u in units.iter().filter(|u| u.uuid.eq_ignore_ascii_case(&uuid)) {
        let url = u.url.trim_end_matches('/').to_string();
        if !fallback_urls.iter().any(|x| x.eq_ignore_ascii_case(&url)) {
            fallback_urls.push(url);
        }
    }

    let mut got: Vec<RevPaths> = Vec::new();
    for chunk in want.chunks(FETCH_CHUNK) {
        let list = chunk
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let entries = match log_verbose(repo_root, &repos_root, &list) {
            Ok(e) => e,
            Err(root_err) => {
                let mut acc = Vec::new();
                let mut any_ok = false;
                for url in &fallback_urls {
                    if let Ok(e) = log_verbose(repo_root, url, &list) {
                        any_ok = true;
                        acc.extend(e);
                    }
                }
                if !any_ok {
                    // 已经补到的先存下，再报这一组的错
                    store(repo_root, &uuid, &got)?;
                    return Err(root_err);
                }
                acc
            }
        };
        for rev in chunk {
            let raw: Vec<String> = entries
                .iter()
                .filter(|e| e.revision == *rev)
                .flat_map(|e| e.paths.iter().cloned())
                .collect();
            let (paths, truncated) = to_repo_paths(&units, &uuid, &raw);
            got.push(RevPaths {
                rev: *rev,
                paths,
                truncated,
            });
        }
    }
    store(repo_root, &uuid, &got)?;
    Ok(got)
}

fn store(repo_root: &str, uuid: &str, got: &[RevPaths]) -> Result<()> {
    if got.is_empty() {
        return Ok(());
    }
    let _guard = cache_lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut cache = read_paths_cache(repo_root, uuid);
    for r in got {
        cache.revs.insert(
            r.rev,
            StoredPaths {
                paths: r.paths.clone(),
                truncated: r.truncated,
            },
        );
    }
    write_paths_cache(repo_root, &cache)
}
