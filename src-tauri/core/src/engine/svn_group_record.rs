//! 按组提交记录：一次按组提交成功之后留给跟进的线索（计划 `2026-12-17-svn-group-commit-pr1.md`
//! Task 3 / 3b）。
//!
//! # 为什么不写 TortoiseSVN 事件
//!
//! 按组提交之后，跟进要把 S（这一组的提交）在 F 上换成 SVN 版本，U（别的提交）照常重放。TortoiseSVN
//! 事件只说「本机在某时刻提交过这些路径」，跟进据此把**所有**改过这些路径的提交都当作候选；
//! `supersede_safe` 在三方合并冲突时把 SVN 版本当成最终结果，U 紧挨着 S 时会被一起换掉，
//! U 的改动从分支上消失（Task 0 实测，决策日志 Task 0 一节）。
//!
//! 记录里带着 S：跟进只许换这些提交，别的提交在 F 上一律不换。与钩子健康与否无关。
//!
//! # 文件
//!
//! `.git/mygitclient/group-commits/<opid>.json`，一次提交一个，原子写。watcher 不把 `.git/mygitclient/`
//! 下的变化当刷新信号（`engine::repo_watch`）。读不懂的文件跳过：它只是线索，缺了跟进照旧按自己的
//! 线索推断，冲突时停在冲突框，不会丢改动。

use crate::engine::svn_baseline::git_dir;
use crate::error::{GitError, Result};
use std::path::PathBuf;

/// 记录格式的版本。读到别的版本跳过。
pub const RECORD_VERSION: u32 = 1;

/// 记录的最长保留时间，与 TortoiseSVN 收件箱的事件同一个数（`tsvn_inbox::EVENT_TTL_MS`）。
pub const RECORD_TTL_MS: i64 = crate::engine::tsvn_inbox::EVENT_TTL_MS;

const DIR: &str = "group-commits";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupRecord {
    pub version: u32,
    pub opid: String,
    /// 提交得到的 revision。
    pub rev: u64,
    pub at_ms: i64,
    /// 提交时分支的 HEAD。
    pub head: String,
    /// F：提交了的文件，仓库相对、正斜杠。
    pub paths: Vec<String>,
    /// S：只有这些提交可以在 F 上换成 SVN 版本。
    pub commits: Vec<String>,
}

fn dir(repo: &str) -> Result<PathBuf> {
    Ok(git_dir(repo)?.join("mygitclient").join(DIR))
}

/// opid 只含十六进制字符（`svn_sync_in::new_opid`）；别的字符拼进文件名之前拒绝。
fn file_name(opid: &str) -> Result<String> {
    if opid.is_empty() || !opid.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(GitError::new(
            "svn_group_record",
            format!("按组提交记录的 opid 不合法：{opid:?}"),
        ));
    }
    Ok(format!("{opid}.json"))
}

/// 写一条记录（同名覆盖）。先写临时文件再改名：崩在中间不会留下半个 JSON。
pub fn write_record(repo: &str, r: &GroupRecord) -> Result<()> {
    let d = dir(repo)?;
    std::fs::create_dir_all(&d)?;
    let path = d.join(file_name(&r.opid)?);
    let text = serde_json::to_string_pretty(r)
        .map_err(|e| GitError::new("svn_group_record", e.to_string()))?;
    let tmp = d.join(format!(
        "{}.{}.tmp",
        file_name(&r.opid)?,
        std::process::id()
    ));
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// 读得懂的记录，按 `at_ms` 升序。目录不在、文件读不了、JSON 坏了、版本不认识都跳过。
pub fn read_records(repo: &str) -> Vec<GroupRecord> {
    let Ok(d) = dir(repo) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&d) else {
        return Vec::new();
    };
    let mut out: Vec<GroupRecord> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice::<GroupRecord>(&b).ok())
        .filter(|r| r.version == RECORD_VERSION)
        .collect();
    out.sort_by(|a, b| (a.at_ms, &a.opid).cmp(&(b.at_ms, &b.opid)));
    out
}

/// 删掉 `done` 说已经用完的记录，以及超过 [`RECORD_TTL_MS`] 的。删不掉的留着，下次再删。
pub fn prune_records(repo: &str, done: &dyn Fn(&GroupRecord) -> bool, now_ms: i64) {
    let Ok(d) = dir(repo) else {
        return;
    };
    for r in read_records(repo) {
        if done(&r) || now_ms - r.at_ms > RECORD_TTL_MS {
            if let Ok(name) = file_name(&r.opid) {
                let _ = std::fs::remove_file(d.join(name));
            }
        }
    }
}

/// 当前时刻（Unix 毫秒）。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
