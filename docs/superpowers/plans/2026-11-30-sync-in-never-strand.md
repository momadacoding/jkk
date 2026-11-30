# 「更新」失败后不再把用户晾在服务器原版上（方案 B）

> 配套实现日志：[`2026-11-30-sync-in-never-strand-decisions.md`](2026-11-30-sync-in-never-strand-decisions.md)

## 1. 背景（2026-11-30 事故，摘要）

- `svn update` 被 Zed 开着的一个文件挡住：svn 用 rename 覆盖替换文件，目标有句柄开着就拒绝（E720005），
  重试约 26 秒后 E155009 + E720005 退出。
- 失败后 `on_update_failed` → `rolled_back_then` → `back_to_orig` → `dirty_w_files` 把 svn 自己没跑完的残留
  当成「不知道是谁改的」，拒绝回到用户分支；提示叫人点「放弃」，而「放弃」走同一道判定、同样被拦。
- 结果：工作区在服务器原版（`svn/base`）上停了 24.5 分钟，只有一条横幅；用户以为改动全丢了（实际一个没丢）。
- 当时**只有** `--perf` 的耗时日志，release 版没有任何常开的日志：判定拦下了哪些条目、各自的 svn 状态是什么，
  事后都只能靠现场回忆。

## 2. 实测事实（2026-11-30，svn 1.14.5，Windows 11，临时仓库）

| 场景 | 结果 |
|---|---|
| update 时一个文件被以「读写删」共享方式开着（同 Zed） | 25.7 s 后 E155009 + E720005：`Can't move '<.svn/tmp/…>' to '<被占文件>': Access is denied.` |
| 被占期间 `svn status` | 根 `! L`；各目录 `L`；**被占文件所在目录里所有被换的文件都显示 `M`**（wc.db 已记新版、磁盘还是旧内容），不止被占的那一个 |
| 被占期间 `svn cleanup` | 约 13 s 后同样 E155009 + E720005，失败 |
| 松开后 `svn cleanup` | 成功：锁清掉，卡住的文件装上，状态全干净；**只有工作副本根**仍是 `item="incomplete"` |
| 服务器删除一个被以「读写删」方式开着的文件 | update 立即成功，文件被删掉（未决 1 的答案：不用查删除） |

推论：失败路径上把用户拦下的主要是「被占目录里的 `M`」，它们在 Clean up 之后就消失；`incomplete` 只在目录条目本身
落进 W 口径时（目录恰好是白名单根，例如它本身是一个 external 的根，或扩展名配置为 `*`）才会被 S4 算进去。

## 3. 规矩

「更新」结束时，不管成功、失败还是取消，工作区只允许两种状态：

1. 回到用户的分支，未提交改动在磁盘上；
2. 停在阻塞式恢复框里，写明改动在哪、卡在哪、下一步做什么。

不允许只剩一条横幅。

## 4. Task

| Task | 内容 | 测试 |
|---|---|---|
| 1 | release 版常开文件日志（`app_log_dir()/jkk.log`，滚动保留）；更新流程关键节点打日志：开始、各阶段、svn update 结果与原话、判定拦下的条目（全字段）、Clean up 结果、占用者、结局 | `cargo test`（日志格式的纯函数） |
| 2 | `file_lock::held_files`：按路径列表探测占用（独占打开 + 30 ms 复检 + Restart Manager） | Windows 单测：被占、没被占、不存在 |
| 3 | 事前拦截：`check_sync_in` 在 `svn status -u` 之后探测这次要替换的本地文件，有占用报 `sync_in_files_in_use`，什么都不动；测试接缝 | 集成测试：被占时预览与执行都拒绝，没有记录、没有 stash、分支没动 |
| 4 | `settle_interrupted_update`（写锁在就自动 Clean up，失败按占用点名报出）；`s4_counts_as_modified` 放过 `incomplete`；接入 `on_update_failed` / `from_stashed` / `abort_sync`；清掉走不通的文案 | 单测 + 集成测试：失败 → 松开 → 继续 = Done；失败 → 松开 → 放弃 = 回原分支；update 没换 git 管文件时直接回原分支 |
| 5 | 记录文件加 `lastError`；`svn_sync_state` 的 `unfinished` 增加 `onBaseline`、`lastError`、`wip`（提交数、stash 文件数） | Rust 测试：旧记录能读；摘要数字正确 |
| 6 | 前端：`describeRecovery` 纯函数、`SyncRecoveryDialog`；`svnSyncFlow` 失败且停在基线上时关掉确认框；`BaselineBanner` 这时不显示未收尾横幅 | vitest、RTL、layout 场景 |
| 7 | 真实窗口 E2E（`pnpm tauri dev` + fixture，PowerShell 占住文件） | 手工清单 |

验证命令：前端 `pnpm build`、`pnpm test`、`pnpm test:layout`；Rust `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`。合并前要有独立 review。

## 5. 非目标

- 成功的更新过程中工作区仍会短暂切到服务器原版（方案 C 另行评估）。
- 不在 jkk 里结束占用进程。
- 交付（`sync_out`）的同类问题不单独处理；共用的 `s4_counts_as_modified` 改动要 review 交付的「停止收尾」。
