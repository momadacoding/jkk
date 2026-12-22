# GPUI 迁移阶段 1b：GPUI 窗口与提交图 — 实现计划

依据：`docs/superpowers/specs/2026-12-19-gpui-migration-design.md` 阶段 1；上一步 1a 见 `2026-12-20-gpui-graph-layout.md`。

## 目标

一个能用的只读窗口：打开仓库，看到与 Tauri 版同一套车道布局的提交图。

## Task

1. `jkk-view`：移植 `src/engine/pathData.ts`（线段 → 折线点：车道内竖直、跨车道用一行高的斜线），连同 `tests/vitest/pathData.test.ts`
2. 新 crate `gpui/app`（package `jkk-gpui`，二进制 `jkk-gpui`），依赖 gpui-kit 1.0、jkk-core、jkk-view
3. 打开仓库：命令行参数给路径；没给时用 GPUI 自带的目录选择框；工具栏「打开…」按钮随时换仓库。读图走 `jkk_core::engine::graph::load`（只读）
4. 提交图：`uniform_list` 虚拟列表画行（工作区伪行、消息、ref 标签、作者、短 hash、本地时间），一层 canvas 按可见条带画线与圆点（实心圆、合并空心环、HEAD 加大、工作区虚线圆、SVN 菱形），配色与 Tauri 版一致（深色背景、12 色车道调色板、标签底色取车道色）
5. 验证：fmt / clippy / test；起一次真实窗口，对一个临时 fixture 仓库截图核对；本仓库自身历史（只读）滚动无卡顿

不做：选中、详情、diff（1c）；文件监听（1d）；搜索、右键菜单、PR 徽标、SVN 混合图的接合。
