//! 逻辑与能力检查都在 `engine::worktree_ops`，这里只转发。
use crate::engine::process_holders::Holder;
use crate::engine::worktree::{read_worktrees, Worktree};
use crate::engine::worktree_ops::{self, DeletedWorktree};
use crate::error::Result;

#[tauri::command(async)]
pub fn read_worktrees_cmd(path: String) -> Result<Vec<Worktree>> {
    read_worktrees(&path)
}

#[tauri::command(async)]
pub fn worktree_holders(path: String, worktree_path: String) -> Result<Vec<Holder>> {
    worktree_ops::worktree_holders(&path, &worktree_path)
}

#[tauri::command(async)]
pub fn terminate_worktree_holder(
    path: String,
    worktree_path: String,
    pid: u32,
    held_path: Option<String>,
) -> Result<()> {
    worktree_ops::terminate_worktree_holder(&path, &worktree_path, pid, held_path.as_deref())
}

#[tauri::command(async)]
pub fn create_worktree(path: String, name: String, branch: Option<String>) -> Result<()> {
    worktree_ops::create_worktree(&path, &name, branch.as_deref())
}

#[tauri::command(async)]
pub fn delete_worktree(
    path: String,
    worktree_path: String,
    force: bool,
) -> Result<DeletedWorktree> {
    worktree_ops::delete_worktree(&path, &worktree_path, force)
}
