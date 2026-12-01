//! 提交图按改动路径搜索的命令入口（设计 `2026-11-30-graph-search-by-path-design.md`）。全部只读。

use crate::engine::commit_paths::{self, CommitPaths};
use crate::engine::svn_log_paths::{self, RevPaths};
use crate::error::GitError;

/// 一批 git 提交各自改了哪些文件。JS 侧参数名：`{ path, oids }`。
#[tauri::command(async)]
pub fn read_commit_paths(path: String, oids: Vec<String>) -> Result<Vec<CommitPaths>, GitError> {
    commit_paths::read_commit_paths(&path, &oids)
}

/// 路径文件里已有的那些 SVN revision 的改动文件，**不联网**。JS 侧参数名：`{ path, revs }`。
#[tauri::command(async)]
pub fn svn_read_log_paths(path: String, revs: Vec<u64>) -> Result<Vec<RevPaths>, GitError> {
    svn_log_paths::read_log_paths(&path, &revs)
}

/// 从服务器补拉这些 SVN revision 的改动文件并写进路径文件。**走网络**。JS 侧参数名：`{ path, revs }`。
#[tauri::command(async)]
pub fn svn_fetch_log_paths(path: String, revs: Vec<u64>) -> Result<Vec<RevPaths>, GitError> {
    svn_log_paths::fetch_log_paths(&path, &revs)
}
