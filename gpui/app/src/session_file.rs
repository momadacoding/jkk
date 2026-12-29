//! 开着哪些仓库、最近打开过哪些，下次打开时接着用。
//!
//! 单独存 `gpuiSession.json`：正式版可能同时开着，两边写同一个文件会互相盖掉。
//! 第一次用时从正式版的 `session.json` 接过来，只读不写。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use jkk_core::engine::session::{self, RecentRepo, Session, SessionView};

use crate::prefs_file;

#[cfg(not(test))]
fn latest() -> &'static AtomicU64 {
    static LATEST: AtomicU64 = AtomicU64::new(0);
    &LATEST
}

/// 窗口测试各在各的线程里同时跑，共用一个号会把别人那次作废。
#[cfg(test)]
fn latest() -> &'static AtomicU64 {
    thread_local! {
        static LATEST: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(0)));
    }
    LATEST.with(|l| *l)
}

static WRITING: Mutex<()> = Mutex::new(());

/// 在后台线程调用：要逐个试着打开，断线的网络盘会卡很久。
pub fn load() -> SessionView {
    let from = |p: Option<std::path::PathBuf>| p.filter(|p| p.exists());
    let path = from(prefs_file::session()).or_else(|| from(prefs_file::stable_session()));
    session::to_view(path.map(|p| session::load_from(&p)).unwrap_or_default())
}

/// 排个号。存是在后台线程做的，先叫的可能后跑到，靠它认出过时的那次。
pub fn ticket() -> u64 {
    latest().fetch_add(1, Ordering::SeqCst) + 1
}

/// 返回更新后的最近列表；已经有更新的一次时不写，返回 None。
pub fn save(ticket: u64, tabs: Vec<String>, active: Option<String>) -> Option<Vec<RecentRepo>> {
    save_to(prefs_file::session().as_deref()?, ticket, tabs, active)
}

fn save_to(
    path: &Path,
    ticket: u64,
    tabs: Vec<String>,
    active: Option<String>,
) -> Option<Vec<RecentRepo>> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    if latest().load(Ordering::SeqCst) != ticket {
        return None;
    }
    let old = if path.exists() {
        session::load_from(path)
    } else {
        let stable = prefs_file::stable_session();
        stable.map(|p| session::load_from(&p)).unwrap_or_default()
    };
    let recent = session::merge_recent(&old.recent, &tabs);
    // 记不住可以接受，不为它打扰
    let _ = session::save_to(path, &Session::new(tabs, active, recent.clone()));
    Some(session::to_recent(recent))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;

    #[test]
    fn only_the_latest_save_is_written() {
        let dir = std::env::temp_dir().join(format!("jkk-session-{}", std::process::id()));
        let path = dir.join("s.json");
        let (old, new) = (ticket(), ticket());
        let tabs = |names: &[&str]| names.iter().map(|n| (*n).to_string()).collect::<Vec<_>>();
        let recent = save_to(&path, new, tabs(&["/x/b"]), Some("/x/b".into())).unwrap();
        assert_eq!(recent[0].path, "/x/b");
        assert!(save_to(&path, old, tabs(&["/x/a"]), None).is_none());
        let read = session::load_from(&path);
        assert_eq!(read.tabs, ["/x/b"]);
        assert_eq!(read.active_tab.as_deref(), Some("/x/b"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
