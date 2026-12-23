# GPUI 迁移阶段 1d：文件监听刷新

> 规格：`docs/superpowers/specs/2026-12-19-gpui-migration-design.md` 阶段 1。
> 实现日志：[2026-12-23-gpui-repo-watch-decisions.md](2026-12-23-gpui-repo-watch-decisions.md)

**目标**：仓库有变化时 GPUI 窗口自己刷新，判断规则与 Tauri 版是同一份代码。

**结构**：监听线程、去抖、相关性判断、同步期间挂起、自己写 index 的豁免都在 `jkk-core` 的 `engine::repo_watch`，用回调报告变化。Tauri 侧只剩「几个标签页共用一条监听」的计数和发事件。

分两个 PR：

| PR | Task | 产出 | 验证 |
|---|---|---|---|
| 1 | 1 抽到 `jkk-core` | `core/src/engine/repo_watch.rs`、`src/commands/watch.rs` | 原有用例原样通过 |
| 1 | 2 线程级测试 | 同上 | 真监听线程：改文件会报、挂起时不报、丢掉句柄就停 |
| 1 | 3 验证与 review | 日志 | `src-tauri/` 三项检查、`tauri dev` 冒烟、独立 review |
| 2 | 4 GPUI 接上监听 | `gpui/app/src/main.rs` | 真实窗口：外部提交、改文件、切分支后自动刷新 |
| 2 | 5 刷新时保留现场 | 同上 | 选中的提交、滚动位置、正在看的文件不变 |
| 2 | 6 验证与 review | 日志 | `gpui/` 三项检查、独立 review |

**不做**：SVN 状态的刷新（阶段 4）、后台 fetch（阶段 3）。
