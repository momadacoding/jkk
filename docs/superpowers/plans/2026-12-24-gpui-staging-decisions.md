# GPUI 迁移阶段 2：暂存与提交 实现日志

> 计划：[2026-12-24-gpui-staging.md](2026-12-24-gpui-staging.md)

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1 选中逻辑 | 完成 | `gpui/view/src/changes/selection.rs` | 17 个用例，移植自两份 vitest |
| 2 暂存冲突确认文案 | 完成 | `gpui/view/src/changes/confirm.rs` | 3 个用例 |
| 3 抽出 diff 面板 | 未开始 | | |
| 4 本地改动视图 | 未开始 | | |
| 5 PR 1 验证与 review | 未开始 | | |
| 6 提交门槛与说明 | 未开始 | | |
| 7 提交框 | 未开始 | | |
| 8 PR 2 验证与 review | 未开始 | | |
| 9 丢弃 | 未开始 | | |
| 10 PR 3 验证与 review | 未开始 | | |

## 决策

### 开工前

- **SVN 混合仓库先不让提交**：正式版的 `handleCommit` 在提交前调 `commitBeforeFollowWarning`，逻辑在前端，不在 `jkk-core`，只走 `backend_for().commit()` 会绕过它。等阶段 4 一起搬。
- **diff 面板先拆再用**：`detail.rs` 已有 1076 行，工具栏、开关、读取、滚动位置都绑在提交上。复制一份会让两处的开关各记各的。
- **丢弃放最后一个 PR**：不可撤销，单独 review。

### Task 1

- **没搬 `firstConflictSelection`**：它服务于「点冲突横幅」，横幅在阶段 3。
- **树在状态刷新时建一次**，两个区各存一份 `SectionTree`。Tauri 版靠 `WeakMap` 按引用缓存，这里由持有者保存，不需要缓存。
- **`active` 要求传入已经对齐过的选中**。Tauri 版在里面再对齐一次，是因为父子组件各算各的；这里选中只有一个持有者。
- **收起目录后去掉看不见的选中**（`prune_hidden`）原来写在组件里，没有单测，这次放进纯逻辑并补了用例。
