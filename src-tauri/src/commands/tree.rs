use crate::engine;

#[tauri::command(async)]
pub fn list_tree(
    path: String,
    rev: String,
) -> Result<crate::engine::tree::TreeListing, crate::error::GitError> {
    engine::tree::list_tree(&path, &rev)
}

/// 命令面板「文件历史… / Blame…」第二步的文件列表：HEAD 里的全部文件，上限 `MAX_HEAD_FILES`。
/// 另开命令而不是给 `list_tree` 加参数：不动现有命令的签名（AGENTS.md §7.3）。
#[tauri::command(async)]
pub fn list_head_files(
    path: String,
) -> Result<crate::engine::tree::TreeListing, crate::error::GitError> {
    engine::tree::list_tree_with_limit(&path, "HEAD", engine::tree::MAX_HEAD_FILES)
}

#[tauri::command(async)]
pub fn read_blob(
    path: String,
    rev: String,
    file: String,
) -> Result<crate::engine::tree::BlobContent, crate::error::GitError> {
    engine::tree::read_blob(&path, &rev, &file)
}
