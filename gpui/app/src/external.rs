//! 外部工具：读配置、打开对比、等它退出。合并冲突在 `conflicts.rs`。

use std::future::poll_fn;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

use jkk_core::engine::external_diff::{self, DiffTarget};
use jkk_core::engine::external_launch::{exit_event, ExternalToolExited};
use jkk_core::engine::external_tools_config::{self, ExternalToolsConfig};
use jkk_core::engine::launcher;
use jkk_core::error::GitError;

use crate::prefs_file;

pub fn config_path() -> Result<PathBuf, GitError> {
    prefs_file::external_tools()
        .ok_or_else(|| GitError::new("external_tools_config", "找不到放配置的目录"))
}

/// 没有这个文件时引擎会写一份默认的，同正式版。
pub fn read_tools() -> Result<ExternalToolsConfig, String> {
    let path = config_path().map_err(|e| e.message)?;
    external_tools_config::load_from(&path).map_err(|e| e.message)
}

/// 用系统的默认程序打开配置文件。在后台线程调用。
pub fn edit_config() -> Result<(), GitError> {
    let path = config_path()?;
    if !path.exists() {
        external_tools_config::load_from(&path)?;
    }
    launcher::open_in_default_app(&path.to_string_lossy())
}

/// 打开一次对比，在后台线程调用。每次都重读配置：改完不用重开窗口。
pub fn compare(
    repo: &str,
    tool_id: &str,
    target: &DiffTarget,
    exit: Arc<Exit>,
) -> Result<(), GitError> {
    let path = config_path()?;
    let cfg = external_tools_config::load_from(&path)?;
    let tool = external_tools_config::find_tool(&cfg, tool_id)?.clone();
    let (worktree, name) = (repo.to_string(), target.file().to_string());
    external_diff::open_external_diff(repo, &cfg, &path, tool_id, target, move |report| {
        exit.put(exit_event(&worktree, &name, &tool, report));
    })
}

/// 工具退出时，它的线程把结果放进来，叫醒界面。
#[derive(Default)]
pub struct Exit(Mutex<(Option<ExternalToolExited>, Option<Waker>)>);

impl Exit {
    pub fn put(&self, exit: ExternalToolExited) {
        let waker = {
            let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            slot.0 = Some(exit);
            slot.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub async fn wait(&self) -> ExternalToolExited {
        poll_fn(|cx| {
            let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match slot.0.take() {
                Some(exit) => Poll::Ready(exit),
                None => {
                    slot.1 = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}
