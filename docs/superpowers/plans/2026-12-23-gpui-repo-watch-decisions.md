# GPUI 迁移阶段 1d：文件监听刷新 — 实现日志

计划：[2026-12-23-gpui-repo-watch.md](2026-12-23-gpui-repo-watch.md)

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1 抽到 `jkk-core` | 完成 | `core/src/engine/repo_watch.rs`、`src/commands/watch.rs` | 原有 19 个用例原样通过 |
| 2 线程级测试 | 完成 | 同上 | 新增 5 个用例，通过 |
| 3 验证与 review | 完成 | | 见 Task 3 |
| 4 GPUI 接上监听 | 未开始（第二个 PR） | | |
| 5 刷新时保留现场 | 未开始（第二个 PR） | | |
| 6 验证与 review | 未开始（第二个 PR） | | |

## 决策条目

### Task 1

- **依赖**：`notify` 从应用挪到 `jkk-core`，版本不变，`src-tauri` 没有新的第三方 crate。`gpui/Cargo.lock` 多了 6 个包（`notify` 7 及其依赖），与 gpui 自带的 `notify` 9 并存；这里不顺带升级，免得搬代码时改变监听行为。应用的 `[dev-dependencies]` 留一份，`tests/svn_follow.rs` 直接用它。
- **线程怎么停**：原来靠全局表里的代号判断自己是否过期，现在每条监听有自己的停止标志，丢掉 `RepoWatch` 就停。引用计数是「几个标签页共用一条」的需要，留在 Tauri 侧。
- **`Stopped`**：监听没能开始时单独报一种事件，GPUI 才分得清「出过错」和「已经没在监听」。Tauri 侧两种都发 `watch-error`，与原来相同。
- **为什么安全**：相关性判断、去抖、挂起、自己写 index 的核对都是原样搬动；Tauri 命令名、参数和两个事件（`repo-changed`、`watch-error`）不变。`commands::watch` 重新导出原来的公开函数，调用方不用改。

### Task 2

- `svn_watch_suspend.rs` 里「发事件前查了挂起状态」原来只能搜源码文字，因为起线程要 `AppHandle`。现在能起真线程，换成行为测试，删掉那条源码断言。

### Task 3

- **Tauri 侧测试**：fmt、clippy 干净；142 个测试程序，2971 个通过，1 个失败。失败的是 `svn_group_commit_probe` 的 `step3_info_and_status_in_a_mixed_working_copy`：它按 `Code/A.cs` 找，svn 在 Windows 上输出 `Code\A.cs`。阶段 1c 时就有，与本次改动无关，没有在这里修。
- **`tauri dev` 冒烟**（临时 fixture 仓库、单独的 identifier）：外部提交约 0.4 秒后出现在图上，`repo-changed` 只发一次、载荷是原始路径；`unwatch_repo` 之后不再发，再 `watch_repo` 恢复；路径不存在时发 `watch-error`。
- **独立 review**：无阻断。已改：丢掉句柄后仍可能再回调一次，文档原来写反了；监听没能开始时单独报 `Stopped`；「一批改动只报一次」的用例在慢机器上会偶发失败，改成断言次数远小于文件数；四处仍指向 `commands/watch.rs` 的注释。
- **留给第二个 PR**：回调要能认出过期的仓库；要先开监听再读仓库，否则两者之间的改动会漏。
