//! 「一个 revision 改了哪些文件」问到的回答，存在 `<仓库根>/.git/mygitclient-svnrevs/<rev>.json`。
//!
//! revision 提交之后不会再变，问过一次就不用再问，重启之后也一样。只存列文件用的几条命令
//! （`log -v` / `ls -R` / `info`），不存文件内容。
//!
//! 存的是 svn 的原样输出，不是换算好的列表：白名单改了以后，同样的回答要换算出不同的结果；
//! 要多问的那几条，键不同，自然会去问。
//!
//! 读不出来、版本或 uuid 对不上都当没存过，写不进去只记日志：这只是加速。

use crate::engine::svn_file_history::svn_text_cached;
use crate::error::{GitError, Result};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::btree_map::{BTreeMap, Entry};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 格式版本。改变字段语义时 +1，旧文件当没有。
const VERSION: u32 = 1;

/// 一个 revision 的回答超过这么大就不存：整个仓库第一次导入那种，几十万个文件。
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// 最多留这么多个 revision，多了删最早存的。
pub const MAX_REVS: usize = 1000;

/// 加起来最多占这么多，同样先删最早存的。
const MAX_TOTAL: u64 = 200 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    /// 同一个目录重新签出到别的仓库后，revision 号指的是别的提交
    uuid: String,
    /// 命令 → 输出
    answers: BTreeMap<String, String>,
}

pub fn cache_dir(repo: &str) -> PathBuf {
    Path::new(repo).join(".git").join("mygitclient-svnrevs")
}

/// 一个 revision 的回答：存过的直接用，没有的去问，最后一起写回去。
pub struct RevAnswers<'a> {
    repo: &'a str,
    uuid: &'a str,
    rev: u64,
    answers: RefCell<BTreeMap<String, String>>,
    changed: Cell<bool>,
}

fn key(args: &[&str]) -> String {
    args.join("\u{1f}")
}

impl<'a> RevAnswers<'a> {
    pub fn load(repo: &'a str, uuid: &'a str, rev: u64) -> Self {
        let read = || -> Option<Stored> {
            let bytes = std::fs::read(file(repo, rev)).ok()?;
            let stored: Stored = serde_json::from_slice(&bytes).ok()?;
            let same = stored.version == VERSION && stored.uuid.eq_ignore_ascii_case(uuid);
            same.then_some(stored)
        };
        RevAnswers {
            repo,
            uuid,
            rev,
            answers: RefCell::new(read().map(|s| s.answers).unwrap_or_default()),
            changed: Cell::new(false),
        }
    }

    /// 存过的回答，**不联网**。
    pub fn stored(&self, args: &[&str]) -> Option<String> {
        self.answers.borrow().get(&key(args)).cloned()
    }

    /// 存过的，或者去问。问来的要不要留下由调用方说（[`Self::keep`]）。
    pub fn ask(&self, args: &[&str]) -> Result<String> {
        match self.stored(args) {
            Some(text) => Ok(text),
            None => svn_text_cached(self.repo, self.uuid, args),
        }
    }

    pub fn keep(&self, args: &[&str], text: &str) {
        if let Entry::Vacant(free) = self.answers.borrow_mut().entry(key(args)) {
            free.insert(text.to_string());
            self.changed.set(true);
        }
    }

    /// 有新的就写回去。两个进程同时写同一个 revision 时后写的为准，丢掉的下次再问。
    pub fn save(self) {
        if !self.changed.get() {
            return;
        }
        let stored = Stored {
            version: VERSION,
            uuid: self.uuid.to_string(),
            answers: self.answers.into_inner(),
        };
        if let Err(e) = write(self.repo, self.rev, &stored) {
            log::warn!("r{} 改了哪些文件没存下来：{}", self.rev, e.message);
        }
    }
}

fn file(repo: &str, rev: u64) -> PathBuf {
    cache_dir(repo).join(format!("{rev}.json"))
}

/// 原子写：先写临时文件再改名，读的人看不到半个文件。
fn write(repo: &str, rev: u64, stored: &Stored) -> Result<()> {
    let bytes =
        serde_json::to_vec(stored).map_err(|e| GitError::new("svn_rev_cache", e.to_string()))?;
    if bytes.len() > MAX_BYTES {
        return Ok(());
    }
    let dir = cache_dir(repo);
    std::fs::create_dir_all(&dir)?;
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = dir.join(format!("{rev}.{}.{nanos}.tmp", std::process::id()));
    let done = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, file(repo, rev)));
    if let Err(e) = done {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    prune(&dir, MAX_REVS, MAX_TOTAL);
    Ok(())
}

/// 只留最近存的：不超过 `max` 个、`bytes` 字节。
fn prune(dir: &Path, max: usize, bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .filter_map(|e| {
            let e = e.ok()?;
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total = 0;
    for (nth, (_, size, path)) in files.iter().rev().enumerate() {
        total += size;
        if nth >= max || total > bytes {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        dir
    }

    #[test]
    fn answers_survive_a_restart_but_not_another_repository() {
        let dir = repo();
        let path = dir.path().to_str().unwrap();
        let answers = RevAnswers::load(path, "u1", 7);
        assert_eq!(answers.stored(&["log", "x"]), None);
        answers.keep(&["log", "x"], "<log/>");
        answers.save();
        let again = RevAnswers::load(path, "U1", 7);
        assert_eq!(again.stored(&["log", "x"]).as_deref(), Some("<log/>"));
        assert_eq!(again.stored(&["log", "y"]), None);
        assert_eq!(RevAnswers::load(path, "u1", 8).stored(&["log", "x"]), None);
        assert_eq!(RevAnswers::load(path, "u2", 7).stored(&["log", "x"]), None);
    }

    #[test]
    fn a_broken_file_counts_as_nothing_stored() {
        let dir = repo();
        let path = dir.path().to_str().unwrap();
        std::fs::create_dir_all(cache_dir(path)).unwrap();
        std::fs::write(file(path, 7), "{\"version\":1").unwrap();
        let answers = RevAnswers::load(path, "u", 7);
        assert_eq!(answers.stored(&["log"]), None);
        answers.keep(&["log"], "ok");
        answers.save();
        let again = RevAnswers::load(path, "u", 7);
        assert_eq!(again.stored(&["log"]).as_deref(), Some("ok"));
    }

    #[test]
    fn only_the_latest_ones_are_kept() {
        let dir = repo();
        for n in 1..=5u64 {
            let p = dir.path().join(format!("{n}.json"));
            std::fs::write(&p, "12345").unwrap();
            let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(n);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(at)
                .unwrap();
        }
        std::fs::remove_dir(dir.path().join(".git")).unwrap();
        let left = || -> Vec<bool> {
            let there = |n| dir.path().join(format!("{n}.json")).exists();
            (1..=5).map(there).collect()
        };
        prune(dir.path(), 3, 100);
        assert_eq!(left(), [false, false, true, true, true]);
        // 个数没超，总大小超了
        prune(dir.path(), 3, 14);
        assert_eq!(left(), [false, false, false, true, true]);
    }
}
