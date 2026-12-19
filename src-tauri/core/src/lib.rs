//! jkk 的 git / SVN 引擎：读取走 libgit2，写入走 git / svn CLI。
//!
//! 不依赖 Tauri。现在由 Tauri 应用（`src-tauri/`）使用，以后的 GPUI 前端也直接依赖它
//! （迁移设计 `docs/superpowers/specs/2026-12-19-gpui-migration-design.md` 阶段 0）。
pub mod engine;
pub mod error;
pub mod vcs;
