//! 手动体检的「磁盘树」：沿用上一次体检自己录出的索引（第 103 号 issue）。
//!
//! 体检要把磁盘上的 W-file 录成一棵树，与基线树比。原来每次都从空索引 `git add -A`：条目没有
//! stat，git 只能把白名单里的文件逐个读出来哈希。大工程（约 3.1 万个文件）上每点一次体检
//! 都要等十几秒，第二次也一样。
//!
//! # 为什么不借基线树或真实索引的 stat
//!
//! 「跟进」用的是 [`crate::engine::svn_baseline::TempIndex::from_tree_keeping_stat`]：从旧基线树
//! 起步、沿用真实索引的 stat。体检不能这样做，因为它检查的就是基线树：
//!
//! - 从基线树起步，基线里多收的、W 之外的文件是已跟踪文件，`add -A -- <W>` 不会摘掉它们，
//!   磁盘树跟着多出同样的文件，这处错就看不见了。
//! - 真实索引的 blob 是工作分支录的。过滤规则改过之后，stat 没变的条目留着旧规则的 blob，
//!   恰好与按旧规则录错的基线一致，同样看不见。
//! - `core.filemode=false` 时 `git add` 沿用已有条目的 mode，起步的索引会把 mode 带进磁盘树。
//!
//! 这里的缓存只来自体检自己：每次录完，把这份临时索引存到 `.git/` 下。它的条目全部由从空索引
//! 起步的 `git add` 链录出，和基线树、工作分支都无关。
//!
//! # 缓存路径怎么保证与从空索引录的结果相同
//!
//! 1. **文件集合**：先不读内容算出从空索引录会收哪些文件（`ls-files -o`，即期望集合，与预检
//!    同一口径），把缓存里不在期望集合里的条目先剔掉，再 `add -A`。录完的集合必须与期望集合
//!    相同，不同就丢掉这次结果、从空索引重录。
//! 2. **blob**：stat 没变的条目沿用缓存里的 blob。只有过滤规则与当初相同，它才等于现在重新
//!    哈希的结果，所以缓存里记着录的时候每个文件的过滤属性（`git check-attr`，各个来源都由
//!    git 算好）和相关配置：配置变了整份作废，某个文件的属性变了就先把它剔掉、重新哈希。
//! 3. **mode**：缓存的条目都是 `git add` 新建的，mode 与从空索引录的相同。
//!
//! 剩下的只有 git 自己对 stat 的信任：内容变了而 size、mtime、ctime 都没变，`git status` 也看不出
//! 来。缓存复制时保留了索引文件的 mtime，racily clean 的条目照样会重新哈希。
//!
//! # 只是缓存
//!
//! 读不出、对不上、写不进都退回从空索引录，不影响体检结论。缓存不是仓库状态，
//! 删掉它只是下一次体检慢一点。

use crate::engine::svn_base_blobs::{config_stamp, read_attrs};
use crate::engine::svn_baseline::{
    copy_with_mtime, git_dir, unique_git_dir_path, IndexEdit, TempIndex,
};
use crate::engine::svn_scope::WScope;
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// 缓存的索引，放在 `.git/` 下。
pub const INDEX_FILE: &str = "mygitclient-check.index";
/// 缓存索引的说明：录的时候的配置与每个文件的过滤属性。
pub const META_FILE: &str = "mygitclient-check.json";
const VERSION: u32 = 1;

/// 同一进程里两次体检不同时读写缓存。跨进程（同一仓库开两个 jkk）不防：两边写进去的都是
/// 同一环境下录出的结果，配错了对也不会差到哪里去，最坏是下一次多哈希几个文件。
static LOCK: Mutex<()> = Mutex::new(());

/// 录出的磁盘树。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskTree {
    pub tree: String,
    /// 这次是否用上了缓存。只给测试和日志看，不影响结论。
    pub reused: bool,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    version: u32,
    /// 见 [`stamp`]。
    config: String,
    /// 多数文件共有的那一份属性；与它相同的文件不单独记，文件才不会有几兆。
    default_attrs: String,
    /// 与 `default_attrs` 不同的文件。
    attrs: BTreeMap<String, String>,
}

impl Meta {
    fn attrs_of(&self, path: &str) -> &str {
        self.attrs.get(path).unwrap_or(&self.default_attrs)
    }
}

/// 把磁盘上 `scope` 里的文件录成一棵树，能用缓存就用缓存。
///
/// 与原来从空索引录的口径相同：`add -A -- <W>`，再补回已在基线里、被 `.gitignore` 挡住的文件
/// （`WScope::hidden_tracked_on_disk`）。全程只写临时索引和 `.git/` 下的缓存，不碰真实索引、
/// HEAD 与工作区。
pub fn record_disk_tree(repo_root: &str, scope: &WScope) -> Result<DiskTree> {
    let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let hidden = scope.hidden_tracked_on_disk()?;
    let config = stamp(repo_root);
    if let Some(config) = &config {
        match reuse(repo_root, scope.whitelist(), &hidden, config) {
            Ok(Some(tree)) => return Ok(DiskTree { tree, reused: true }),
            Ok(None) => {}
            Err(e) => log::warn!("体检的缓存索引用不上，这次从空索引录：{}", e.message),
        }
    }
    let idx = TempIndex::empty(repo_root)?;
    idx.add_all(repo_root, scope.whitelist())?;
    idx.add_paths(repo_root, &hidden)?;
    let tree = idx.write_tree(repo_root)?;
    if let Some(config) = &config {
        save(repo_root, &idx, config, None);
    }
    Ok(DiskTree {
        tree,
        reused: false,
    })
}

/// 从缓存起步录。没有可用的缓存返回 `None`；中途出错或集合对不上返回错误，调用方都退回从空索引录。
fn reuse(
    repo_root: &str,
    whitelist: &[String],
    hidden: &[String],
    config: &str,
) -> Result<Option<String>> {
    let dir = git_dir(repo_root)?;
    let cached = dir.join(INDEX_FILE);
    let Some(meta) = read_meta(&dir.join(META_FILE)) else {
        return Ok(None);
    };
    if meta.version != VERSION || meta.config != config || !cached.is_file() {
        return Ok(None);
    }

    // 期望集合：从空索引录会收的文件。只走目录、不读内容，与预检的预言同一口径
    let mut expected = TempIndex::empty(repo_root)?.ls_others(repo_root, whitelist)?;
    expected.extend(hidden.iter().map(|p| p.replace('\\', "/")));
    let attrs = attrs_of(repo_root, &expected)?;

    let idx = TempIndex::empty(repo_root)?;
    // 必须保留 mtime：git 判 racily clean 靠条目 mtime 与索引文件自己的 mtime 比
    copy_with_mtime(&cached, idx.path())?;
    // 剔掉不该在的（白名单收窄、新的忽略规则），和过滤属性变了、旧 blob 不能再信的
    let stale: Vec<IndexEdit> = idx
        .ls_files(repo_root)?
        .into_iter()
        .filter(|p| {
            !expected.contains(p) || attrs.get(p).map(String::as_str) != Some(meta.attrs_of(p))
        })
        .map(|path| IndexEdit::Remove { path })
        .collect();
    idx.apply_edits(repo_root, &stale)?;
    idx.add_all(repo_root, whitelist)?;
    idx.add_paths(repo_root, hidden)?;

    let got = idx.ls_files(repo_root)?;
    if got != expected {
        return Err(GitError::new(
            "svn_check_index_mismatch",
            format!(
                "从缓存起步录出 {} 个文件，从空索引录应当是 {} 个（多：{:?}，少：{:?}）",
                got.len(),
                expected.len(),
                got.difference(&expected).take(5).collect::<Vec<_>>(),
                expected.difference(&got).take(5).collect::<Vec<_>>(),
            ),
        ));
    }
    let tree = idx.write_tree(repo_root)?;
    save(repo_root, &idx, config, Some(attrs));
    Ok(Some(tree))
}

/// 影响 `git add` 录出的 blob 与 mode 的配置。仓库打不开时 `None`：这次不用也不写缓存。
fn stamp(repo_root: &str) -> Option<String> {
    let repo = git2::Repository::open(repo_root).ok()?;
    let mut text = config_stamp(&repo);
    let cfg = repo.config().ok()?;
    for name in [
        "core.filemode",
        "core.symlinks",
        "core.ignorecase",
        "core.precomposeunicode",
    ] {
        text.push_str(&format!(
            "\n{name}={}",
            cfg.get_string(name).unwrap_or_default()
        ));
    }
    Some(text)
}

fn attrs_of(repo_root: &str, paths: &BTreeSet<String>) -> Result<BTreeMap<String, String>> {
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let list: Vec<&str> = paths.iter().map(String::as_str).collect();
    let attrs = read_attrs(repo_root, &list)?;
    if attrs.len() != paths.len() {
        return Err(GitError::new(
            "svn_check_index_attrs",
            format!(
                "git check-attr 对 {} 个文件只给了 {} 条结果",
                paths.len(),
                attrs.len()
            ),
        ));
    }
    Ok(attrs)
}

fn read_meta(path: &Path) -> Option<Meta> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// 把这次录完的索引存成缓存。写失败只记日志。
///
/// 先删说明、再换索引、最后写说明：中途失败时没有说明，下一次从空索引录，不会拿新索引配旧说明。
fn save(repo_root: &str, idx: &TempIndex, config: &str, attrs: Option<BTreeMap<String, String>>) {
    if let Err(e) = try_save(repo_root, idx, config, attrs) {
        log::warn!("写不进体检的缓存索引，下次体检照常全量哈希：{}", e.message);
    }
}

fn try_save(
    repo_root: &str,
    idx: &TempIndex,
    config: &str,
    attrs: Option<BTreeMap<String, String>>,
) -> Result<()> {
    let attrs = match attrs {
        Some(a) => a,
        None => attrs_of(repo_root, &idx.ls_files(repo_root)?)?,
    };
    let dir = git_dir(repo_root)?;
    let meta_path = dir.join(META_FILE);
    match std::fs::remove_file(&meta_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let tmp = unique_git_dir_path(repo_root, "index")?;
    let placed = copy_with_mtime(idx.path(), &tmp)
        .and_then(|()| std::fs::rename(&tmp, dir.join(INDEX_FILE)).map_err(GitError::from));
    if let Err(e) = placed {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let text = serde_json::to_string(&compact(config, attrs))
        .map_err(|e| GitError::new("svn_check_index", e.to_string()))?;
    crate::engine::session::write_atomic(&meta_path, &text)
}

/// 出现最多的那份属性记成默认值，其余逐个记。
fn compact(config: &str, attrs: BTreeMap<String, String>) -> Meta {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for v in attrs.values() {
        *counts.entry(v.as_str()).or_default() += 1;
    }
    let default_attrs = counts
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .map(|(v, _)| v.to_string())
        .unwrap_or_default();
    let attrs = attrs
        .into_iter()
        .filter(|(_, v)| *v != default_attrs)
        .collect();
    Meta {
        version: VERSION,
        config: config.to_string(),
        default_attrs,
        attrs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_keeps_only_the_paths_that_differ_from_the_most_common_attrs() {
        let attrs = BTreeMap::from([
            ("a".to_string(), "text=unset\n".to_string()),
            ("b".to_string(), "text=unset\n".to_string()),
            ("c".to_string(), "filter=x\n".to_string()),
        ]);
        let m = compact("cfg", attrs);
        assert_eq!(m.default_attrs, "text=unset\n");
        assert_eq!(m.attrs.len(), 1);
        assert_eq!(m.attrs_of("a"), "text=unset\n");
        assert_eq!(m.attrs_of("c"), "filter=x\n");
    }

    #[test]
    fn compact_of_nothing_is_empty() {
        let m = compact("cfg", BTreeMap::new());
        assert!(m.default_attrs.is_empty());
        assert!(m.attrs.is_empty());
    }
}
