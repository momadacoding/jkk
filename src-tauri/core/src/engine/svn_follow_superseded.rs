//! 冲突框那次跟进里 F2 ①（自己已经用 TortoiseSVN 提交过的路径取 SVN 版本）换掉了什么，留给手动跟进。
//!
//! 对象层重放换掉 A、在 B 上冲突时，冲突框只列 B；手动跟进的 rebase 不换 A 就会先停在 A。手动跟进时
//! 不能重算：基线已经发布，jkk 再失焦一次，新快照就盖掉了认出 A 的那一份。所以把结论存下来。
//!
//! 每条分支一份：在另一条分支上弹冲突框，不能盖掉这条分支的结论（第二轮 review 第 2 条）。
//!
//! 只在分支、分支的 HEAD、新基线都和当时一样时才用。对不上、文件坏了、读不了，一律当作没有：rebase
//! 照样在那些文件上停住让人判断，不会多换东西。

use crate::engine::session::write_atomic;
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 原 commit → 换成 SVN 版本的路径。
pub(crate) type Superseded = BTreeMap<String, BTreeSet<String>>;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Records {
    new_base: String,
    /// 分支名 → 那条分支的结论。
    branches: BTreeMap<String, Record>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    head: String,
    paths: Superseded,
}

/// `<repo>/.git/mygitclient/follow-superseded.json`。
fn record_path(repo: &str) -> PathBuf {
    Path::new(repo)
        .join(".git")
        .join("mygitclient")
        .join("follow-superseded.json")
}

/// 记下这条分支这次冲突框的结论，盖掉它上一次的。清单为空也写：上一次的不能留给这一次的冲突框用。
///
/// 新基线变了，别的分支存的也都对不上了，一起丢掉，文件不会越积越大。
///
/// 写不成只记日志并删掉旧的：手动跟进退回不走 F2 ① 的做法，不能因此不让用户跟进。
pub(crate) fn save(repo: &str, branch: &str, head: &str, new_base: &str, paths: &Superseded) {
    let path = record_path(repo);
    let mut records = read(repo)
        .filter(|r| r.new_base == new_base)
        .unwrap_or_else(|| Records {
            new_base: new_base.to_string(),
            branches: BTreeMap::new(),
        });
    records.branches.insert(
        branch.to_string(),
        Record {
            head: head.to_string(),
            paths: paths.clone(),
        },
    );
    let saved: Result<()> = serde_json::to_string(&records)
        .map_err(|e| GitError::new("svn_follow_superseded", format!("序列化失败: {e}")))
        .and_then(|text| write_atomic(&path, &text));
    if let Err(e) = saved {
        log::warn!("记不下换成 SVN 版本的清单，手动跟进时不用它：{}", e.message);
        let _ = std::fs::remove_file(&path);
    }
}

/// 当时的结论；和现在的分支、HEAD、新基线对不上时为空。
pub(crate) fn load(repo: &str, branch: &str, head: &str, new_base: &str) -> Superseded {
    read(repo)
        .filter(|r| r.new_base == new_base)
        .and_then(|mut r| r.branches.remove(branch))
        .filter(|r| r.head == head)
        .map(|r| r.paths)
        .unwrap_or_default()
}

/// 没有文件、读不了、内容坏了都是 `None`。
fn read(repo: &str) -> Option<Records> {
    let raw = match std::fs::read(record_path(repo)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            log::warn!("换成 SVN 版本的清单读不了，按没有处理：{e}");
            return None;
        }
    };
    serde_json::from_slice(&raw)
        .map_err(|e| log::warn!("换成 SVN 版本的清单坏了，按没有处理：{e}"))
        .ok()
}
