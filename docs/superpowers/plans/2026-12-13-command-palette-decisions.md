# 命令面板（Ctrl+P）实现日志

计划：`2026-12-13-command-palette.md` · 设计：`../specs/2026-12-13-command-palette-design.md`

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 1 后端截断修复 + `list_head_files` | 完成 | `src-tauri/src/engine/tree.rs`、`commands/tree.rs`、`lib.rs`、`tests/tree.rs`、`src/engine/types.ts`、`src/store/repoStore.ts` | `cargo test --test tree --test commands_are_async` 9/9；fmt、clippy、`pnpm build` 通过 |
| 2 匹配 / 排序 / 快捷键 | 完成 | `src/engine/commandPalette.ts`、`tests/vitest/commandPalette.test.ts` | vitest 27/27（20 万路径筛选含在内，整文件 81ms） |
| 3 条目构造 | 完成 | `src/engine/paletteEntries.ts`、`tests/vitest/paletteEntries.test.ts` | vitest 24/24；`pnpm build` 通过 |
| 4 工具栏执行器与自定义命令共用 | 完成 | `Toolbar.tsx`、`CustomCommandBar.tsx`、`customCommandsStore.ts`、`RepoTab.tsx`、`tests/vitest/Toolbar.test.tsx` | Toolbar 14/14；全量 `pnpm test` 128 文件 2456 条通过；`pnpm build` 通过 |
| 5 `CommandPalette` 组件 + 布局场景 | 完成 | `src/components/CommandPalette.tsx`、`src/styles.css`、`tests/layout/{scenarios.ts,harness.tsx}`、`tests/vitest/CommandPalette.test.tsx`；顺带改 `commandPalette.ts`、`paletteEntries.ts`（keywords） | CommandPalette 19/19；全量 `pnpm test` 129 文件 2478 条；`pnpm build`；`pnpm test:layout` 277/277（含 palette-long 两种窗口尺寸 10 条） |
| 6 接入 App / RepoTab + 手工验证 | 未开始 | | |
| 7 收尾（全量验证、README、独立 review、PR） | 未开始 | | |

## 决策条目

### 设计阶段（2026-12-13）

- **计划没写的坑**：`list_tree` 超过 2 万个文件时，`TreeWalkResult::Abort`（`GIT_EUSER`）让 `walk` 返回 `Err`，整次调用失败，`truncated` 从来没有为真过（git2-0.20.4 `src/tree.rs:55`、`:614`，读源码确认）。`CommitDetailView` 的「文件太多」提示因此一直是死代码。Task 1 修。
- **计划没写的坑**：Force push 的确认框和 `busy` 在 `Toolbar.tsx` 组件内部，`RepoTab.runToolbar` 不弹确认框；`askConfirm(` 只许出现在 `Toolbar.tsx`。所以执行器提成 `Toolbar.tsx` 导出的 hook（Task 4）。
- **为什么这么改是安全的**：面板所有执行都调用原入口的处理函数（检出含 `handleCheckoutBehind` 分流、工具栏含确认框），不新增任何 git 写路径；后端只多一个只读命令。

### Task 2

- **计划的错误**：计划里「连续命中比分散命中分高」用 `l_o_g` 作分散样本，但 `_` 之后算单词开头会加分，`l_o_g` 反而比 `login` 分高，用例与打分规则矛盾。改用 `lxoxg`。
- **偏离计划**：查询里的空白一律忽略（计划没写）。不这样的话输入 `feat login` 匹配不到 `feat/login`；「分支 log」仍能按组名命中，因为组名匹配对的是「组名 label」整串。
- **偏离计划**：`rankFiles` 同分时短路径在前（计划没写排序的次级键）。

### Task 3

- **偏离计划**：`RepoHandlers.runCustom` 收下标而不是 id。自定义命令的 id 允许重复（`CustomCommandBar` 的 key 也因此带下标），按 id 找会总是执行第一条同名命令。
- **计划没写的坑**：远程分支要排除 `*/HEAD`（`refs/remotes/origin/HEAD` 是指向默认分支的符号引用），否则「检出为本地分支」会建出叫 `HEAD` 的分支。已加测试。
- **偏离计划**：条目的二级文字定为：标签「当前 / 已打开」、最近仓库「最近」、远程分支「远程」、worktree 显示其分支、自定义命令「自定义命令」（计划留给实现者）。

### Task 4

- **计划没写的坑**：`RepoTab` 在 1124 行附近有早退（`state.loading && commits.length === 0` 时返回 Loading）。新 hook 若放在 render 前（计划暗示的位置）就成了按条件调用，loading 切换时 React 的 hook 顺序会乱。改放到早退之前。
- **偏离计划**：SVN 的 `handleSvnUpdate` / `handleSvnDeliver` 在早退之后才由 `createSvnSync*Flow` 建出来，执行器拿不到。用 `svnFlowRef` 在 render 末尾转交，执行器收两个稳定的包装函数。Task 6 的 provider 同理，必须放在早退之前。
- **为什么这么改是安全的**：`useToolbarRunner` 的逻辑与原 `Toolbar.run` 逐行相同（确认 → busy → onRun → finally 复位）；SVN 两个按钮原来 `void onSvnUpdate().finally(...)`，现在 `try/finally` 包同一调用，失败时同样复位、同样把异常抛给调用方。`askConfirm(` 仍只出现在 `Toolbar.tsx`，守卫测试照常通过。

### Task 5

- **计划没写的坑**：命令的 label 是中文（「文件历史…」「更新」「设置」），只按 label 匹配时，英文输入状态下打 `hist` 搜不到「文件历史…」。组件测试第一次跑就暴露了。`PaletteEntry` 加可选 `keywords`（不显示、只参与匹配，比 label 命中低 5 分），给所有中文名的命令配英文关键词；`commandPalette.test.ts`、`paletteEntries.test.ts` 各补用例。
- **计划没写的坑**：布局测试 `dialogs.layout.ts` 要求每个弹框都有 `.dialog-actions` 里的按钮（`m.buttons.length > 0`）。面板原设计没有按钮；而点背景不关，只用鼠标的人就出不去。加一个按钮条：第一步「关闭」、第二步「返回」，与 Esc 走同一个函数。
- **偏离计划**：回车执行 `run` 条目时先 `onDone`（父组件关面板），`setTimeout(run, 0)` 下一拍再执行。动作可能紧接着弹别的框（设置、Force push 确认），面板还开着的话两层框抢焦点。同 `ContextMenu` 的做法。
- **偏离计划**：Toolbar 现在要求 `customCommands`，布局复现页 `harness.tsx` 的 `toolbar-ctrl` 场景补了一个空的 stub（`tsconfig.layout.json` 会查）。
