use crate::engine::conflicts::{self, ConflictInfo};
use crate::error::Result;

/// 冲突文件的 stage 信息与五种情况的分类（spec §4.1）。没有冲突时返回空列表。
#[tauri::command(async)]
pub fn read_conflicts(path: String) -> Result<Vec<ConflictInfo>> {
    conflicts::read_conflicts(&path)
}

/// ③ 一边删一边改的二选一：`keep` 为真保留修改后的文件，否则删除。立即暂存。
#[tauri::command(async)]
pub fn resolve_delete_modify(path: String, file: String, keep: bool) -> Result<()> {
    conflicts::resolve_delete_modify(&path, &file, keep)
}

/// 整个文件取冲突的某一边（`ours` = stage 2 / HEAD，`theirs` = stage 3），立即暂存（第 51 条）。
/// `overwrite`：用户已确认可以覆盖与 HEAD 不同的工作区文件。
#[tauri::command(async)]
pub fn resolve_take_side(
    path: String,
    file: String,
    side: conflicts::Side,
    overwrite: bool,
) -> Result<()> {
    conflicts::resolve_take_side(&path, &file, side, overwrite)
}

/// merge / rebase / cherry-pick / revert 的 `--continue`。`expected` 是界面上看到的 `repo_state`，
/// 与执行时不一致就拒绝。
#[tauri::command(async)]
pub fn continue_operation(
    path: String,
    expected: String,
) -> Result<crate::engine::operation::ContinueOutcome> {
    crate::engine::operation::continue_operation(&path, &expected)
}

/// 对应的 `--abort`，二次确认在前端。`expected` 同 [`continue_operation`]。
#[tauri::command(async)]
pub fn abort_operation(path: String, expected: String) -> Result<()> {
    crate::engine::operation::abort_operation(&path, &expected)
}

/// 本机 merge driver 配置检查（spec §4.6）。不报错：检查失败写在 `incomplete` 里。
#[tauri::command(async)]
pub fn check_merge_drivers(path: String) -> crate::engine::merge_drivers::DriverReport {
    crate::engine::merge_drivers::check_merge_drivers(&path)
}
