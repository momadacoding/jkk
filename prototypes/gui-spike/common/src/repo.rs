use std::collections::HashMap;
use std::path::Path;

use git2::{BranchType, DiffFormat, Oid, Repository, Sort};

/// 列表一行需要的提交信息
#[derive(Debug, Clone)]
pub struct CommitRow {
    pub id: Oid,
    pub short: String,
    pub summary: String,
    pub author: String,
    /// 秒级 Unix 时间
    pub time: i64,
    /// 预先格式化好的 `YYYY-MM-DD HH:MM`（UTC+8），渲染时不再做格式化
    pub date: String,
    pub parents: Vec<Oid>,
    /// 指向本提交的分支名（本地分支），给行内标签用
    pub refs: Vec<String>,
}

/// 按拓扑 + 时间顺序读所有本地分支可达的提交，最多 `limit` 个。
pub fn load_commits(repo_path: &Path, limit: usize) -> Result<Vec<CommitRow>, git2::Error> {
    let repo = Repository::open(repo_path)?;

    let mut refs: HashMap<Oid, Vec<String>> = HashMap::new();
    let mut walk = repo.revwalk()?;
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
    for branch in repo.branches(Some(BranchType::Local))? {
        let (branch, _) = branch?;
        if let (Some(target), Ok(Some(name))) = (branch.get().target(), branch.name()) {
            refs.entry(target).or_default().push(name.to_string());
            walk.push(target)?;
        }
    }

    let mut out = Vec::new();
    for oid in walk.take(limit) {
        let oid = oid?;
        let c = repo.find_commit(oid)?;
        let id_hex = oid.to_string();
        out.push(CommitRow {
            id: oid,
            short: id_hex[..8].to_string(),
            summary: c.summary().unwrap_or("").to_string(),
            author: c.author().name().unwrap_or("").to_string(),
            time: c.time().seconds(),
            date: format_date(c.time().seconds()),
            parents: c.parent_ids().collect(),
            refs: refs.remove(&oid).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Unix 秒 → `YYYY-MM-DD HH:MM`（固定 UTC+8，原型不处理时区）
pub fn format_date(ts: i64) -> String {
    let t = ts + 8 * 3600;
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    // Howard Hinnant 的 civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60
    )
}

/// HEAD 相对第一个父提交的 unified patch 文本
pub fn head_patch(repo_path: &Path) -> Result<String, git2::Error> {
    let repo = Repository::open(repo_path)?;
    let head = repo.head()?.peel_to_commit()?;
    let new_tree = head.tree()?;
    let old_tree = head.parent(0).ok().map(|p| p.tree()).transpose()?;
    let diff = repo.diff_tree_to_tree(old_tree.as_ref(), Some(&new_tree), None)?;
    let mut text = String::new();
    diff.print(DiffFormat::Patch, |_, _, line| {
        let origin = line.origin();
        if matches!(origin, '+' | '-' | ' ') {
            text.push(origin);
        }
        text.push_str(&String::from_utf8_lossy(line.content()));
        true
    })?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::format_date;

    #[test]
    fn formats_in_utc_plus_8() {
        // 1700000000 = 2023-11-14 22:13:20 UTC
        assert_eq!(format_date(1_700_000_000), "2023-11-15 06:13");
        assert_eq!(format_date(0), "1970-01-01 08:00");
        // 闰日
        assert_eq!(format_date(951_782_400 - 8 * 3600), "2000-02-29 00:00");
    }
}
