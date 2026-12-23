//! 监听仓库变化的命令。判断和线程在引擎里（`engine::repo_watch`，GPUI 前端共用），
//! 这里只管「几个标签页共用一条监听」和把变化发给前端。

use crate::engine::path::normalize;
pub use crate::engine::repo_watch::{
    is_relevant, is_watch_suspended, resume_watch, suspend_watch, OwnIndexWrite, WatchSuspension,
};
use crate::engine::repo_watch::{RepoWatch, WatchEvent};
use crate::error::{GitError, Result};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter};

/// 归一化路径 → (监听, 引用计数)。
///
/// 每个标签页监听自己的仓库；多个标签打开同一个路径时共用一条监听，
/// 计数到 0 才丢掉它，线程随之退出。
static WATCHERS: OnceLock<Mutex<HashMap<String, (RepoWatch, usize)>>> = OnceLock::new();

fn watchers() -> &'static Mutex<HashMap<String, (RepoWatch, usize)>> {
    WATCHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_err() -> GitError {
    GitError::new("mutex", "lock failed")
}

#[tauri::command(async)]
pub fn watch_repo(handle: AppHandle, path: String) -> Result<()> {
    let mut map = watchers().lock().map_err(|_| lock_err())?;
    map.entry(normalize(&path))
        .and_modify(|(_, refs)| *refs += 1) // 已有线程在看这个路径，挂个引用就够了
        .or_insert_with(|| {
            let repo = path.clone();
            let watch = RepoWatch::start(&path, move |event| {
                let _ = match event {
                    // 带上路径，前端各标签据此只刷新自己那个仓库
                    WatchEvent::Changed => handle.emit("repo-changed", &repo),
                    WatchEvent::Error(e) | WatchEvent::Stopped(e) => handle.emit("watch-error", e),
                };
            });
            (watch, 1)
        });
    Ok(())
}

#[tauri::command(async)]
pub fn unwatch_repo(path: String) -> Result<()> {
    let key = normalize(&path);
    let mut map = watchers().lock().map_err(|_| lock_err())?;
    if let Some((_, refs)) = map.get_mut(&key) {
        *refs -= 1;
        if *refs == 0 {
            map.remove(&key);
        }
    }
    Ok(())
}
