//! 手动体检里 `S`（本地改过的 W-file）的逐文件核对（第 78 号 issue 第 3 条）。
//!
//! # 为什么需要
//!
//! 体检的判据 `D \ S == ∅` 比的是**磁盘与服务器**。`S` 里那些路径的磁盘内容就是用户改过的，
//! 这条判据对它们什么也证明不了，原来只能整批报成「未覆盖」（§6.8.7）。
//!
//! # 怎么核对
//!
//! 「`svn cat -r BASE` 取字节 → 算 blob」，与基线树里的 blob 比。`-r BASE` 读本地 pristine，
//! 不联网（[`crate::engine::svn_pristine`]）；取数沿用录制的并行实现。
//!
//! # 对不上不等于撒谎：svn 给的是翻译过的字节
//!
//! 基线里的文件多数是**干净时**由 `git add` 录的。混合仓库写了 `* -text`
//! （[`crate::engine::svn_attributes::EOL_RULE`]），录下的就是当时磁盘上的原字节。而 svn 判
//! 「干净」比的是规范化之后的内容，`svn cat` 给的是**翻译过**的字节（独立 review H1，svn 1.14 实测）：
//!
//! | 属性 | 磁盘上（svn 仍说干净） | `svn cat -r BASE` |
//! |---|---|---|
//! | `svn:eol-style=native` | 编辑器存成的 `a\nb\n` | `a\r\nb\r\n` |
//! | `svn:keywords=Id` | 没展开的 `$Id$` | `$Id: K.cs 1 … $` |
//!
//! 所以 blob 对不上时先查这个文件在 BASE 上的属性：
//!
//! - 设了 `svn:eol-style`：两边行尾都归一成 LF 再比，相同即算核对过
//! - 设了 `svn:keywords` 或 `svn:special`：说不清，报未覆盖
//! - 属性读不到：报未覆盖
//! - 都没设：svn 比的就是原字节，对不上即撒谎
//!
//! 判成撒谎的再读一次 `svn status`：读状态与读 pristine 之间有人跑过 update，revision 会变
//! （独立 review M3），这种降为未覆盖。
//!
//! # 只核对 BASE 与记账一致的文件
//!
//! pristine 是**这个文件 BASE revision** 上的内容，基线记的是 `map.rev_of(path)` 上的内容。
//! 两个 revision 不等时（只对这个文件跑过 `svn update`），内容不同也不能说明基线错了，
//! 只能照旧报未覆盖。不核对、照旧报出的还有：服务器上没有的（`added` / 未版本控制，Fix 是
//! Drop）、复制来的、`replaced`、墓碑里的，以及取数失败的——这些情况下原来就报未覆盖，
//! 现在仍然如此，结论不会比原来更乐观。

use crate::engine::git_cli::{run_git, run_git_bytes};
use crate::engine::svn_baseline::hash_blob_dry;
use crate::engine::svn_basemap::BaseMap;
use crate::engine::svn_cli::run_svn;
use crate::engine::svn_dirty::Fix;
use crate::engine::svn_pristine::{cat_base, BaseContent};
use crate::engine::svn_xml::{parse_prop_names, StatusEntry};
use crate::error::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// 核对的结论。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// 仍然没法核对的路径，保持传入时的顺序。
    pub unverified: Vec<String>,
    /// 基线树里的内容与 pristine 对不上的路径，已排序。
    pub lying: Vec<String>,
}

/// 一个候选文件比下来的结果。
enum Verdict {
    Covered,
    Unverified,
    Lying,
}

/// 对 `unverified` 里能核对的文件逐个核对。
///
/// - `baseline_tree`：基线 commit 的树 OID
/// - `dirty` / `fixes`：`read_dirty` 与 `classify` 的结果，`unverified` 是由它们算出来的
/// - `reread`：判出撒谎时重读一次 `svn status`（同一组 target 的 `read_dirty`），见模块文档
pub fn verify_explained(
    repo_root: &str,
    baseline_tree: &str,
    map: &BaseMap,
    dirty: &[StatusEntry],
    fixes: &BTreeMap<String, Fix>,
    unverified: &[String],
    reread: impl FnOnce() -> Result<Vec<StatusEntry>>,
) -> Result<Outcome> {
    let entries = by_path(dirty);
    let candidates: BTreeSet<&str> = unverified
        .iter()
        .map(String::as_str)
        .filter(|p| checkable(p, map, fixes, &entries))
        .collect();
    if candidates.is_empty() {
        // 一个进程都不起：干净或只有新加文件的工作副本，体检耗时与原来相同
        return Ok(Outcome {
            unverified: unverified.to_vec(),
            lying: Vec::new(),
        });
    }

    let tree = baseline_blobs(repo_root, baseline_tree)?;
    let todo: Vec<&str> = candidates.iter().copied().collect();
    let verdicts = crate::engine::svn_init::run_parallel(
        &todo,
        crate::engine::svn_init::fetch_workers(),
        |path| Ok(judge(repo_root, path, &tree)),
    )?;
    let mut verdict: HashMap<&str, Verdict> = todo.iter().copied().zip(verdicts).collect();

    // 判成撒谎的，状态在这期间变过就不算（独立 review M3）
    let accused: Vec<&str> = todo
        .iter()
        .copied()
        .filter(|p| matches!(verdict.get(p), Some(Verdict::Lying)))
        .collect();
    if !accused.is_empty() {
        let fresh = reread()?;
        let fresh = by_path(&fresh);
        for p in accused {
            let same = match (entries.get(p), fresh.get(p)) {
                (Some(a), Some(b)) => a.revision == b.revision && a.item == b.item,
                _ => false,
            };
            if !same {
                verdict.insert(p, Verdict::Unverified);
            }
        }
    }

    let mut out = Outcome::default();
    for path in unverified {
        match verdict.get(path.as_str()) {
            Some(Verdict::Covered) => {}
            Some(Verdict::Lying) => out.lying.push(path.clone()),
            Some(Verdict::Unverified) | None => out.unverified.push(path.clone()),
        }
    }
    out.lying.sort();
    Ok(out)
}

fn by_path(entries: &[StatusEntry]) -> HashMap<String, &StatusEntry> {
    entries
        .iter()
        .map(|e| (e.path.replace('\\', "/"), e))
        .collect()
}

/// 这个路径能不能核对，理由见模块文档「只核对 BASE 与记账一致的文件」。
fn checkable(
    path: &str,
    map: &BaseMap,
    fixes: &BTreeMap<String, Fix>,
    entries: &HashMap<String, &StatusEntry>,
) -> bool {
    if fixes.get(path) != Some(&Fix::TakeBase) || map.gone.contains_key(path) {
        return false;
    }
    let Some(e) = entries.get(path) else {
        return false;
    };
    // `replaced` 不带历史时 pristine 是哪一版说不清；复制来的取到的是复制源的内容
    let shape_ok = matches!(
        e.item.as_str(),
        "modified" | "deleted" | "missing" | "conflicted"
    );
    let base_matches = e
        .revision
        .and_then(|r| u64::try_from(r).ok())
        .is_some_and(|r| r > 0 && r == map.rev_of(path));
    shape_ok && !e.copied && base_matches
}

/// 基线树里的一个条目。
struct TreeEntry {
    mode: String,
    oid: String,
}

/// 基线树里每个 blob 条目（含符号链接）。
///
/// 整棵树列一遍，不带 pathspec：候选路径当 pathspec 会撞上 `*`、`[` 的 glob 语义，
/// 而白名单按扩展名收的代码文件，整棵树列一遍也只是几千行。
fn baseline_blobs(repo_root: &str, tree: &str) -> Result<HashMap<String, TreeEntry>> {
    let out = run_git(repo_root, &["ls-tree", "-r", "-z", tree])?;
    let mut blobs = HashMap::new();
    for rec in out.split('\0').filter(|r| !r.is_empty()) {
        // `<mode> SP <type> SP <oid> TAB <path>`
        let Some((meta, path)) = rec.split_once('\t') else {
            continue;
        };
        let meta: Vec<&str> = meta.split(' ').collect();
        if let (Some(mode), Some(&"blob"), Some(oid)) = (meta.first(), meta.get(1), meta.get(2)) {
            blobs.insert(
                path.to_string(),
                TreeEntry {
                    mode: (*mode).to_string(),
                    oid: (*oid).to_string(),
                },
            );
        }
    }
    Ok(blobs)
}

/// 比一个文件。任何一步失败都落「未覆盖」：原来这批路径整批报未覆盖，某一个说不清时照旧，
/// 体检的其余结论不受影响。
fn judge(repo_root: &str, path: &str, tree: &HashMap<String, TreeEntry>) -> Verdict {
    let Ok(BaseContent::Bytes(pristine)) = cat_base(repo_root, path) else {
        return Verdict::Unverified;
    };
    let Some(entry) = tree.get(path) else {
        // 服务器在这个 revision 上有它（pristine 取得到、BASE 与记账一致），基线树里却没有。
        // 只差大小写时不下结论：Windows 上同一个文件，svn 与 git 记下的写法可能不同
        let lower = path.to_lowercase();
        if tree.keys().any(|k| k.to_lowercase() == lower) {
            return Verdict::Unverified;
        }
        return Verdict::Lying;
    };
    // 符号链接（`svn:special`）之类：录制与 pristine 的对应关系说不清
    if entry.mode != "100644" && entry.mode != "100755" {
        return Verdict::Unverified;
    }
    // 只算 OID、不写对象库（独立 review L3）
    match hash_blob_dry(repo_root, path, &pristine) {
        Ok(oid) if oid == entry.oid => return Verdict::Covered,
        Ok(_) => {}
        Err(_) => return Verdict::Unverified,
    }
    // 对不上：看 svn 有没有翻译过这个文件的字节（模块文档「对不上不等于撒谎」）
    let Some(props) = base_props(repo_root, path) else {
        return Verdict::Unverified;
    };
    let has = |name: &str| props.iter().any(|p| p == name);
    if has("svn:keywords") || has("svn:special") {
        return Verdict::Unverified;
    }
    if !has("svn:eol-style") {
        return Verdict::Lying;
    }
    let Ok(recorded) = run_git_bytes(repo_root, &["cat-file", "blob", &entry.oid]) else {
        return Verdict::Unverified;
    };
    if to_lf(&recorded) == to_lf(&pristine) {
        Verdict::Covered
    } else {
        Verdict::Lying
    }
}

/// 这个文件在 BASE 上设了哪些属性；读不到时 `None`。
///
/// 只在 blob 对不上时才问，一次一个路径。`-r BASE` 读的是 pristine 那一侧的属性，对
/// `svn delete` 过、从磁盘上丢了的文件也读得到。
fn base_props(repo_root: &str, path: &str) -> Option<Vec<String>> {
    // 空 peg 后缀：路径里的 `@` 不被当成 peg revision（同 `cat_base`）
    let arg = format!("{path}@");
    let xml = run_svn(repo_root, &["proplist", "-r", "BASE", "--xml", "--", &arg]).ok()?;
    parse_prop_names(&xml).ok()
}

/// CRLF 与单独的 CR 都换成 LF。`svn:eol-style` 无论取哪个值，svn 比较前都按这个口径归一。
pub(crate) fn to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push(b'\n');
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::to_lf;

    #[test]
    fn to_lf_folds_crlf_and_lone_cr() {
        assert_eq!(to_lf(b"a\r\nb\rc\n"), b"a\nb\nc\n");
        assert_eq!(to_lf(b""), b"");
        assert_eq!(to_lf(b"\r\r\n"), b"\n\n");
    }
}
