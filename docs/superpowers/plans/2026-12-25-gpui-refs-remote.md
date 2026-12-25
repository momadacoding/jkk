# GPUI 迁移阶段 3：分支与远程

> 规格：`docs/superpowers/specs/2026-12-19-gpui-migration-design.md` 阶段 3。阶段 2 已于 2026-12-25 合并完。
> 实现日志：[2026-12-25-gpui-refs-remote-decisions.md](2026-12-25-gpui-refs-remote-decisions.md)

**目标**：在 GPUI 窗口里管理分支、tag、worktree、stash，与远程同步，处理冲突，用命令面板直达。规则与 Tauri 版相同。

**先决问题**：worktree 与远程操作的逻辑现在写在 Tauri 命令文件里（`src-tauri/src/commands/worktree.rs` 2060 行、`remote.rs`、`ops.rs` 的一部分），GPUI 用不到。所以第一个 PR 只搬代码，不加界面。

## 分七个 PR

| PR | Task | 产出 | 验证 |
|---|---|---|---|
| 1 | 1 搬进引擎 | `commands/{worktree,remote}.rs` 与 `ops.rs` 里 tag、检出远程分支、删远程分支、cherry-pick、revert、存 patch 的逻辑移到 `src-tauri/core/src/engine/`；命令文件只剩转发 | 行为不变：`src-tauri/` 全部测试、`pnpm tauri dev` 冒烟 |
| 2 | 2 侧边栏只读 | 分支（本地 / 远程、当前分支、落后领先）、tag、worktree、stash 四个分区，点分支定位到图上 | 移植 `sidebarLink`、`tagOrder`、`stashLabel`、`worktreeName` 的用例 |
| 2 | 3 检出 | 双击 / 右键检出本地分支、远程分支、tag；双击 worktree 换到那个目录 | 有未提交改动、分支已被别的 worktree 占用、detached HEAD |
| 3 | 4 分支与 tag 的写操作 | 新建、改名、删除（可连远程与 worktree 一起删）、建 tag、推 tag，PR 编号徽章 | 移植 `deleteBranchTargets`、`deleteBranchNote`、`prs` 的用例；未合并分支、删到一半失败 |
| 3 | 5 提交行右键菜单 | 从这里建分支 / tag、检出、cherry-pick、revert、存 patch、复制 | 移植 `commitActions` 的用例 |
| 4 | 6 工具栏 | Fetch / Pull / Push / Stash 及各自的 Ctrl 变体，进度、停止、自动 fetch | 移植 `toolbarActions`、`singleFlight`、`autoFetch` 的用例；本地 bare 仓库当远程 |
| 4 | 7 stash 分区的写操作 | Apply / Pop / Drop，Drop 后可撤销 | 列表在外面变过时不能删错那一条 |
| 5 | 8 worktree 新建与删除 | 对话框、占用进程列表 | 有未提交改动、目录被占用、残留目录 |
| 6 | 9 冲突 | 状态横幅、继续 / 放弃、整个取一边、保留或删除、打开外部合并工具 | 移植 `conflicts`、`conflictView` 的用例；merge、rebase、cherry-pick、revert 四种 |
| 7 | 10 命令面板 | 仓库、分支、worktree、命令 | 移植 `commandPalette`、`paletteEntries` 的用例 |

每个 PR 最后都做三件事：两侧检查、真窗口操作、独立 review。写操作最重的 3、5、6 要单独说明会丢什么数据。

## 必须守住的规则

- **按 `Capabilities` 裁剪**。SVN 混合仓库不显示 tag、worktree、远程、cherry-pick 的入口，基线分支不给改名和删除。引擎里的守卫随代码一起搬，不能只靠界面藏入口。
- **同一仓库同一时间只有一个写操作**，沿用阶段 2 的 `Sync`。连远程的命令可能跑几分钟，期间本地暂存要不要拦，PR 4 开工时按 Tauri 版的做法定，写进日志。
- **被停止或超时的命令按「可能做了一半」处理**：照样刷新。
- **删除、强推、放弃合并之前一定确认**，Enter 不执行；框里写的以引擎算出的结果为准（阶段 2 Task 10 的教训），点下之后情况变了就不执行。
- **stash 按 oid 认，不按序号认**：序号在外面 stash 一次就全变了。
- **换仓库后**，旧仓库迟到的结果不能写进新界面。

## 重点复核的输入

1. 还没有提交的仓库、detached HEAD、没有任何远程、上游已被删掉的分支。
2. 分支名含 `/`、中文、以 `-` 开头，本地分支和 tag 同名。
3. 几百个分支与 tag：侧边栏不卡，沿用虚拟列表。
4. 删分支连带删远程和 worktree，中间一步失败：说清哪些已经删了。
5. 凭据失效、网络断开、推送被拒绝：说清原因，界面不能一直转。

## 验收

规格写的是「对照现有 E2E 清单逐条走」，但 `docs/superpowers/e2e/` 现有四份都是 SVN 和外部工具的，**没有分支与远程的清单**。PR 2 开始为本阶段建一份，每个 PR 补上自己那部分，最后在真窗口里整体走一遍。

## 不做

- 多仓库标签页：规格没有列进任何阶段，PR 2 开工时在日志里定归属。这个阶段双击 worktree 是在当前窗口换过去。
- SVN 的更新、交付、跟进及其冲突（阶段 4）。
- 设置、自定义命令、外部工具的配置界面（阶段 5）。PR 6 只读现有配置文件。
- 文件历史与 Blame：同样没有列进任何阶段，和标签页一起定。
