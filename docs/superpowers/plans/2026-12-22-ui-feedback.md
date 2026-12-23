# 统一操作反馈 — 实现计划

- 日期：2026-12-22
- 依据：用户反馈「有些按钮点了没反馈，例如体检基线」；用户在 2026-12-22 选了「统一反馈」方案（不整体重画）
- 原型与前后对比：jsdom 里跑真实前端 + 假后端，同一组操作点完后 0.2 / 3 / 6 秒屏幕上有什么（见 decisions 文件）

## 三条规则（GPUI 版照用）

1. **点下去 0.1 秒内一定有变化。** 要等的事：目的地框立刻打开、框里转圈；或确认框留着、确认键转圈，做完再关。
2. **超过约 1 秒的事进「进行中」。** 工具栏右端一个胶囊：在做什么、跑了几秒；多项时「N 项进行中」，点开看列表。同一件事在跑时再点，不发第二次，把它亮出来。
3. **做完一定有结局。** 成功：右下角提示，约 3 秒自己消失，可带一个动作（撤销、查看）。失败：沿用现有出口（顶部红条或框内错误），本计划不改错误的去处。

## 范围

| Task | 内容 |
|---|---|
| 0 | 反馈状态 `src/store/feedbackStore.ts`（纯逻辑 + 订阅）与 `src/components/FeedbackLayer.tsx`（提示、胶囊），样式进 `styles.css`；vitest |
| 1 | 体检基线：新 `BaselineCheckDialog`，点下去立刻打开、转圈计时、可「放到后台」；后台做完给提示，点「查看」打开结论。结论文案仍只来自 `describeHealth`。布局场景 + harness |
| 2 | `runGitOp` / `runAndRefresh` / `runToolbar` 返回命令是否成功，成功才给提示（失败时它们自己已经报错） |
| 3 | 提交右键菜单：Checkout / Cherry Pick / Revert 的确认框走 `action` + `busyLabel`；复制、新建分支 / 标签、存补丁给提示 |
| 4 | 侧栏：双击切分支、stash 应用 / 弹出 / 删除进「进行中」并给提示；删除 stash 给「撤销」 |
| 5 | Rust：`stash_store`（`git stash store -m <msg> <oid>`），oid 只收 40 / 64 位十六进制；SVN 混合仓库同步进行中拒绝；fixture 测试 |
| 6 | WORKTREES「+」先问名字（预填原来的 `wt-<时间>`），名字只收不带路径分隔的安全字符 |
| 7 | 其余复制点（分支名、版本号、文件路径）统一走提示；TortoiseSVN 钩子、拆出仅本地文件读状态时进「进行中」 |
| 8 | 验证：`pnpm build`、`pnpm test`、`cargo fmt/clippy/test`（Rust 部分）、独立 review；`pnpm test:layout` 需要 Edge，这台机器没有，留给 Windows |

## 不做

- 不改错误的显示方式（顶部红条仍在）。
- 不碰 `GroupCommitDialog`（PR #261 在改）。
- 不动 GPUI 侧代码；规则写在本文件，迁移时照用。
