//! GPUI 前端的纯视图逻辑：不依赖 gpui、不碰 git，只做数据变换，可以直接单测。
//!
//! 每个模块都从 Tauri 版前端的 `src/engine/*.ts` 移植过来，测试与 `tests/vitest/` 一一对应。
//! 过渡期两边并存，改其中一边的行为要同步另一边（迁移设计阶段 1）。
pub mod changes;
pub mod commit;
pub mod desktop;
pub mod diff;
pub mod graph;
pub mod history;
pub mod refs;
pub mod remote;
pub mod shell;
pub mod sidebar;
pub mod svn;
pub mod worktree;
