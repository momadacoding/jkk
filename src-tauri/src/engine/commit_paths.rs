//! 提交图按路径搜索：一批 git 提交各自改了哪些文件（设计 `2026-11-30-graph-search-by-path-design.md` §4.2）。
//!
//! 只读。先走 libgit2（[`git_read::commits_changed_paths`]），读不了的形态整批退回**一条**
//! `git log`，不逐个提交起进程：一批 200 个提交、每个 45 ms 的话就是 9 秒。

use crate::engine::git_cli::run_git;
use crate::engine::git_read;
use crate::error::{GitError, Result};
use serde::Serialize;

/// 每个提交最多存这么多条路径。美术一次交几万个文件时，全存下来既占内存又让搜索变慢，
/// 而那种提交靠文件名搜到它的意义也不大。
pub const MAX_PATHS: usize = 5000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPaths {
    pub oid: String,
    /// 仓库根相对、`/` 分隔，按字节排序。
    pub paths: Vec<String>,
    /// 超过 [`MAX_PATHS`] 时只给前面那些。
    pub truncated: bool,
}

/// 顺序同 `oids`。空输入直接返回空，不开仓库、不起进程（AGENTS.md §6.2）。
pub fn read_commit_paths(repo: &str, oids: &[String]) -> Result<Vec<CommitPaths>> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let raw = git_read::or_cli(
        "列提交改过的路径",
        || git_read::commits_changed_paths(repo, oids),
        || read_via_cli(repo, oids),
    )?;
    Ok(raw
        .into_iter()
        .map(|(oid, mut paths)| {
            let truncated = paths.len() > MAX_PATHS;
            paths.truncate(MAX_PATHS);
            CommitPaths {
                oid,
                paths,
                truncated,
            }
        })
        .collect())
}

/// 退回用的 git 命令，`pub` 只为让测试和进程内的结果逐条比。
///
/// - `--no-walk=unsorted`：只看给出的这些提交，按给出的顺序；
/// - `--diff-merges=first-parent`：合并提交只对第一个父提交比，与详情面板一致；
/// - `--root`：根提交对空树比（`log.showRoot` 可能被用户关掉）；
/// - `--no-renames`：重命名记成删 + 加，两个路径都能搜到；
/// - `--no-show-signature`：`log.showSignature` 会把签名信息混进输出。
///
/// 输出形如 `\x01<oid>\0\n<路径>\0<路径>\0\x01<oid>\0…`（2026-11-30 实测 git 2.51），空提交只有头。
pub fn read_via_cli(repo: &str, oids: &[String]) -> Result<Vec<(String, Vec<String>)>> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "log",
        "--no-walk=unsorted",
        "--format=%x01%H",
        "-z",
        "--name-only",
        "--no-renames",
        "--diff-merges=first-parent",
        "--root",
        "--no-show-signature",
        "--no-color",
    ];
    // oid 都是十六进制，校验过才进命令行，不会被当成选项
    for o in oids {
        if o.is_empty() || !o.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(GitError::new(
                "commit_paths_bad_oid",
                format!("不是提交 id：`{o}`"),
            ));
        }
        args.push(o.as_str());
    }
    args.push("--");
    let out = run_git(repo, &args)?;
    let mut got = Vec::new();
    for record in out.split('\x01').filter(|r| !r.is_empty()) {
        let mut parts = record.split('\0');
        let oid = parts.next().unwrap_or("").trim().to_string();
        let mut paths: Vec<String> = parts
            .map(|p| p.strip_prefix('\n').unwrap_or(p).to_string())
            .filter(|p| !p.is_empty())
            .collect();
        paths.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        got.push((oid, paths));
    }
    // 按输入的写法对回去：git 输出的是完整小写 oid
    let mut out = Vec::with_capacity(oids.len());
    for o in oids {
        let lower = o.to_ascii_lowercase();
        let paths = got
            .iter()
            .find(|(g, _)| g.starts_with(&lower))
            .map(|(_, p)| p.clone())
            .ok_or_else(|| {
                GitError::new("commit_paths_missing", format!("git log 没有返回 {o}"))
            })?;
        out.push((o.clone(), paths));
    }
    Ok(out)
}
