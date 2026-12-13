# 命令面板（Ctrl+P）设计

## 1. 为什么做

Fork 的 Ctrl+P（Quick Launch）可以用键盘搜到仓库、分支和操作，回车就能执行。本应用没有对应功能：

- 切仓库要找到标签页，或者回到空状态页翻「最近打开」
- 检出分支要在侧边栏的分支列表里找到它再双击
- 文件历史和 Blame 只能从 Local Changes 或提交详情里**右键某个文件**进入，没在改动列表里的文件根本没有入口

目标：按一次 Ctrl+P，敲几个字母，回车，完成上面任意一件事。

## 2. 目标 / 非目标 / 反目标

**目标**

- 一个搜索框，搜「仓库 / 分支 / worktree / 命令」，结果分组显示（spec 讨论中的方案 C）
- 命令里包含「文件历史…」和「Blame…」，选中后进入第二步：只搜文件
- 执行的效果和从原入口点进去**完全一致**：确认框、禁用原因、报错、刷新都沿用原来的那条路径

**非目标（第一版不做）**

- tag、stash 条目（第二版）
- 用户自定义 Ctrl+P 的按键
- 最近使用记录跨重启保存
- 搜提交（已有 Ctrl+F）

**反目标（做出来但出现这些就算失败）**

- 面板绕开原入口，自己再写一遍检出 / 执行逻辑，导致两处行为不一致（例如检出落后于基线的分支时，面板跳过了 `handleCheckoutBehind` 的提示）
- 在 SVN 混合仓库里出现工具栏上本来隐藏的操作（fetch / pull / push、远程分支、worktree）
- 打开面板就去读整棵文件树，导致大仓库按 Ctrl+P 卡顿
- 输入法组词时，回车 / Esc 被面板拿走

## 3. 约束（来自现有代码）

| 约束 | 出处 |
|---|---|
| Ctrl+F 已用于提交搜索，Ctrl+Shift+F 留作别用；Ctrl+P 目前未被占用 | `src/engine/commitSearch.ts` `windowSearchKey` |
| 快捷键要按 `windowSearchKey` 的规则处理：组词时不响应；非拉丁布局下回退看物理键位 `KeyP` | 同上 |
| SVN 混合仓库按 `Capabilities` 隐藏 git 专属入口 | `src/engine/capabilities.ts`、`toolbarActions.ts` `visibleToolbarActions` |
| 工具栏动作由 `planToolbarAction` 翻译成后端调用，带确认文案 | `src/engine/toolbarActions.ts` |
| 自定义命令展开占位符后经 `run_custom_command` 执行 | `src/engine/customCommands.ts`、`src/store/customCommandsStore.ts` |
| 文件历史入口是 `RepoTab.openFileHistory(target)`；target 由 `fileHistory.ts` 构造 | `src/components/RepoTab.tsx`、`src/engine/fileHistory.ts` |
| Blame 看哪一版由 `workdirHistoryInfo` 决定（工作区 / 工作区已删则 HEAD） | `src/engine/fileHistory.ts` |
| 文件列表用 `list_tree(path, 'HEAD')`。**现有缺陷**：超过上限（2 万）时回调返回 `TreeWalkResult::Abort`（即 `GIT_EUSER`），`walk` 把它当错误返回，整次调用失败，`truncated = true` 永远到不了前端（git2-0.20.4 `src/tree.rs:55`、`:614`）。`CommitDetailView` 的「文件太多」提示因此也从没出现过 | `src-tauri/src/engine/tree.rs:25-45` |
| 工具栏的 Force push 确认框和执行中置灰（`busy`）写在 `Toolbar.tsx` 组件内部，不在 `RepoTab.runToolbar` 里；`askConfirm` 只允许出现在 `Toolbar.tsx` | `Toolbar.tsx` `run`、`dialogGuards.test.ts`「原生确认框只留给固定文案」 |
| 弹框（带 `dialog-overlay`）：遮罩上不挂事件、点背景不关；不自己挂键盘监听、不自己认 Escape，Esc 走 `useFocusTrap` 的回调 | `tests/vitest/dialogGuards.test.ts` |
| BranchView 双击检出是 RepoTab 里的内联箭头函数 | `RepoTab.tsx` `<BranchView onCheckout=…>` |
| 自定义命令列表由 `useCustomCommands()` 读，每个实例各读各的；执行失败目前只记在 `CustomCommandBar` 的局部状态里 | `customCommandsStore.ts`、`CustomCommandBar.tsx` |
| WebView2 可能把 Ctrl+P 当作打印快捷键（未核实本应用是否已关闭浏览器快捷键） | — |
| 仓库可能还没有提交（`headHash === ''`），这时 `list_tree(HEAD)` 会失败 | `RepoTab.tsx` `hasHead` |
| 新弹框须在 `tests/layout/scenarios.ts` 和 `harness.tsx` 各加一个超长场景，并跑 `pnpm test:layout` | `AGENTS.md` §5.1 |
| 组件不直接 `invoke`；纯逻辑放 `src/engine/` 并用 vitest 测 | `AGENTS.md` §7.2、§7.5 |

## 4. 方案取舍

### 4.1 搜索范围

| 方案 | 做法 | 结论 |
|---|---|---|
| A 只做跳转 | 仓库、分支、worktree、tag | 不能执行 Fetch / Pull 这类操作，没选 |
| B 只做命令 | 工具栏动作、设置、自定义命令 | 切仓库、切分支这两个最常用的需求没覆盖，没选 |
| **C 混合（选定）** | 一个框，结果按组显示 | 和 Fork 用法一致，不用记前缀 |

### 4.2 文件历史 / Blame 怎么选文件

| 方案 | 做法 | 结论 |
|---|---|---|
| **① 两步（选定）** | 先选「文件历史…」或「Blame…」，再进只搜文件的第二步 | 默认的混合结果里不出现文件，大仓库里分支和命令不会被淹没 |
| ② 文件混在结果里 | 回车打开历史，Ctrl+回车打开 Blame | 文件多的仓库里分支被挤到下面；Ctrl+回车不容易被发现 |
| ③ 前缀切换 | 输入 `@` 进入文件模式 | 要记前缀 |

用户选择：C + ①。

## 5. 设计

### 5.1 条目与回车行为

| 组 | 条目 | 来源 | 回车 | 何时出现 |
|---|---|---|---|---|
| 仓库 | 已打开的标签页 | App `tabs` | 切到该标签 | 总是 |
| 仓库 | 最近打开（未开标签、`exists` 为真） | App `recent` | 在新标签打开（`openInNewTab`，已开则切过去） | 总是；`exists` 为假的不列 |
| 分支 | 本地分支（当前 HEAD 除外） | 当前仓库 `state.refs` | 检出。先把 BranchView 的内联 `onCheckout` 抽成 RepoTab 里的具名函数（含 `svnBranchesBehind` 分支走 `handleCheckoutBehind`），BranchView 和面板都调它 | 有打开的仓库 |
| 分支 | 远程分支 | 当前仓库 `state.refs` | 调用 BranchView 右键菜单里同一个 `handleCheckoutRemote` | `capabilities.remotes` |
| worktree | 当前仓库的其他 worktree | `state.worktrees` | 在新标签打开（同 WorktreeView 的 `onOpenInNewTab`） | `capabilities.worktrees` |
| 命令 | Fetch / Pull / Push / Stash（各自含 Ctrl 变体，如 Fetch all、Force push） | `visibleToolbarActions` + `planToolbarAction` | 和工具栏按钮走**同一个执行器**：确认框 + `busy` + `runToolbar`。做法见 §5.5「工具栏执行器」 | 按能力裁剪，与工具栏一致 |
| 命令 | SVN 的 Update / 交付，以及「SVN ▾」菜单里的全部项（体检基线… / TortoiseSVN 钩子… / 纳入更多扩展名…） | 工具栏上已有的 SVN 按钮和菜单 | 调用工具栏同一个处理函数；有禁用原因（`svnBlockedReason`、`checkBlockedReason`、执行中）时条目置灰并显示原因 | SVN 混合仓库，且对应回调存在 |
| 命令 | 自定义命令 | 与 `CustomCommandBar` 共用同一份列表（§5.5） | 展开占位符后执行；失败走 RepoTab 的 `reportError`，显示在仓库的错误条上 | 有配置时 |
| 命令 | 打开仓库… / 设置 | App `handleOpenRepo` / `openSettings` | 同原入口 | 总是 |
| 命令 | 文件历史… / Blame… | — | 进入第二步（§5.3） | 有打开的仓库；`headHash === ''` 时置灰，写「还没有提交」 |

置灰的条目照样列出、可以被搜到，但回车无效，行尾显示原因。这样用户知道「这个操作存在，只是现在不能用」。

### 5.2 匹配与排序

- 模糊匹配：输入的字符按顺序出现在条目文字里即命中（子序列），大小写不敏感。打分规则：连续命中、命中单词开头（`/`、`-`、`_`、`.`、空格之后，或驼峰大写处）加分。
- 搜索的文字是「条目名 + 组名」，所以输入 `pull` 能搜到 Pull 命令，输入 `分支 log` 也能缩到分支组。
- 排序：先按分数，同分时本次运行内最近用过的靠前，再按组的固定顺序（仓库 → 分支 → worktree → 命令）。
- 输入为空时：每组只列前几条（最近使用优先），避免一打开就是一长串。
- 每组显示数量设上限，整体只渲染前若干条；具体数字由实现者定。

### 5.3 第二步：选文件

```
┌ 文件历史 ─ 选文件 ──────────────────┐
│ > login                             │
├─────────────────────────────────────┤
│ src/auth/login.ts             ↵ 历史 │
│ src/auth/loginForm.tsx        ↵ 历史 │
│ Esc 返回命令列表                     │
└─────────────────────────────────────┘
```

1. 选中「文件历史…」或「Blame…」后，标题变成对应名称，输入框清空，进入文件模式。
2. **进入这一步时**才读文件列表；读取期间显示「正在读取文件列表…」。同一个面板打开期间只读一次。
3. 列表为 HEAD 里的全部文件，读取方式见 §5.7。`truncated` 为真时在底部注明「文件太多，只列出了前 N 个」。
4. 匹配规则同 §5.2，文件名部分（最后一个 `/` 之后）命中额外加分。
5. 回车：
   - 文件历史：`historyTargetForWorkdir(path, info.blameRev, 'history')`
   - Blame：`historyTargetForWorkdir(path, info.blameRev, 'blame')`
   - `info` 由 `workdirHistoryInfo(path, state.status, conflicts)` 算出，所以工作区里已删除的文件，Blame 会退回 HEAD 那一版
   - 然后调用 `openFileHistory(target)`，并关闭面板
6. Esc 回到第一步（保留第一步原来的输入）；在第一步再按 Esc 关闭面板。
7. `list_tree` 失败：在列表区显示错误文字（经 `toErrorMessage`），不弹框。

### 5.4 按键

| 按键 | 作用 |
|---|---|
| Ctrl+P（macOS Cmd+P） | 打开 |
| ↑ / ↓ | 移动选中，首尾不循环 |
| Enter | 执行选中项 |
| Esc | 第二步回第一步；第一步关闭 |
| 点击条目 | 执行 |
| 点面板外 | **不关闭**（与本仓库所有弹框一致，见下） |

- 快捷键判断写成 `src/engine/` 里的纯函数，规则沿用 `windowSearchKey`：`isComposing` 时不响应；带 Shift / Alt 不响应（留给以后）；`key` 不是拉丁字母时看 `code === 'KeyP'`。
- Ctrl+P 的窗口监听挂在 App 上，不挂在面板组件里（守卫禁止弹框自挂键盘监听）。
- **只要是 Ctrl+P 就 `preventDefault`**，包括面板不响应的情况（其他弹框开着、组词中除外），避免 WebView2 弹出打印框。
- 面板已打开时再按 Ctrl+P 不做任何事（焦点已在输入框里）；关闭只用 Esc。
- 输入框里的 Enter 同 `inputSearchKey`：组词时、自动重复时不响应。
- Esc 不由面板自己认，走 `useFocusTrap(ref, onEscape)` 的回调；回调里按当前在第几步决定「回第一步」还是「关闭」。
- 其他弹框（确认框、设置等）打开时，Ctrl+P 不打开面板。

**为什么点外面不关**：面板就是一个普通弹框，带 `dialog-overlay`。本仓库的约定是点背景不关框、关框只走按钮和 Esc，`dialogGuards.test.ts` 会检查这一点（来由：确认框里点偏一下，已经打的字就没了）。面板沿用这条约定，好处是不用给守卫开例外，遮罩还能挡住背后的按钮，不会点外面关面板时误点到 Push。代价是关面板只能按 Esc。

### 5.5 结构

```text
src/engine/commandPalette.ts      纯逻辑：条目类型、模糊匹配打分、排序、分组截断、快捷键判断
src/components/CommandPalette.tsx 只负责渲染和按键分发
App.tsx                           挂监听；提供仓库组 + 打开仓库 / 设置命令
RepoTab.tsx（当前活动的那个）      提供分支 / worktree / 命令 / 文件历史条目，以及它们的执行函数
```

- 条目带一个 `run()` 回调，回调直接调用原入口的处理函数。面板本身不知道什么是检出、什么是 fetch。
- 仓库相关条目只能由当前活动的 RepoTab 提供，因为处理函数（`runAndRefresh`、`handleCheckoutBehind`、`openFileHistory`）都在那里。具体怎么把这些条目交给 App 里的面板（注册回调、context 或把面板挂进 RepoTab）由实现者定，约束是：**只有活动标签的条目可见**，切标签后旧标签的条目不能残留。
- 没有打开任何仓库（空状态页）时，面板只有仓库组和「打开仓库… / 设置」。
- 不新增依赖：模糊匹配自己写，逻辑量很小。
- **工具栏执行器**：把 `Toolbar.tsx` 里 `run` 的「确认 → busy → onRun」这段提成一个 hook，仍然**定义在 `Toolbar.tsx` 里并从那里导出**（`askConfirm` 的调用位置留在这个文件里，守卫不用改）。hook 由 RepoTab 调用一次，执行函数和 `busy` 同时交给 Toolbar 和面板，所以从面板执行 Push 时，工具栏按钮同样显示执行中、同样置灰，两边不会并发。
- **自定义命令**：`useCustomCommands()` 从 `CustomCommandBar` 提到 RepoTab，只建一个实例，列表同时传给 `CustomCommandBar` 和面板，保证两边一致。
- 后端改动只有 §5.7 这一处。

### 5.7 文件列表的读取（后端）

1. **修复现有缺陷**：`engine::tree::list_tree` 超过上限时不再让 `walk` 报错。回调里记下 `truncated`，然后返回 `Abort`；`walk` 返回 `GIT_EUSER` 错误且 `truncated` 为真时，当作正常结束。其他错误照常返回。这同时修好了 `CommitDetailView` 的「文件太多」提示。
2. **面板用更高的上限**：2 万的上限是给「整棵树铺进 DOM」定的。面板只渲染前若干条匹配结果，而前序遍历截断会把排在后面的目录整个丢掉，对找文件很不利。给引擎函数加一个上限参数：现有的 `list_tree` 命令仍然用 2 万；面板用一个新命令 `list_head_files(path)`，上限 20 万，只读 HEAD。之所以另开命令，而不是给 `list_tree` 加可选参数，是为了保持现有命令签名不变（AGENTS.md §7.3）。
3. 没有提交的仓库（`headHash === ''`）不会调用到这个命令，因为入口已经置灰；万一调用到了，返回的错误照 §5.3 第 7 步显示。
4. Rust 集成测试：用 fixture 仓库覆盖三种情况：文件数恰好等于上限（`truncated = false`）、超过上限（返回前 N 条且 `truncated = true`，不报错）、空树。
5. 前端性能：20 万条路径下每敲一个字符做一次子序列匹配。要实测耗时，超过约 30ms 就加防抖，或在上一次结果里继续筛（输入只是在末尾追加字符时）。

### 5.6 样式与布局

- 面板固定在窗口上方居中，宽度有上限；列表区可滚动，选中项始终滚到可见范围内。
- 复用现有 `.dialog` 的颜色和字号变量。
- 按 AGENTS.md §5.1：在 `tests/layout/scenarios.ts` 和 `harness.tsx` 加一个超长场景（很长的分支名和文件路径、很多条结果），跑 `pnpm test:layout`。

## 6. 测试

| 层 | 覆盖 |
|---|---|
| `tests/vitest/commandPalette.test.ts` | 子序列匹配与打分；单词开头 / 驼峰加分；空输入的分组截断；同分时最近使用优先；按能力裁剪（SVN 下没有 fetch / 远程分支 / worktree）；`headHash === ''` 时文件历史置灰；快捷键判断（组词、Shift/Alt、俄文布局 `KeyP`、AZERTY） |
| `tests/vitest/CommandPalette.test.tsx`（jsdom） | ↑↓ 移动、Enter 调用 `run`、置灰项回车不执行、Esc 两级返回、第二步只调用一次 `list_tree`、`truncated` 提示、读取失败显示错误 |
| `src-tauri/tests/`（fixture 仓库） | §5.7 第 4 步的三种情况 |
| `dialogGuards.test.ts`（现有，不改） | 面板带 `dialog-overlay` 后自动纳入检查：遮罩无事件、无自挂键盘监听、Esc 走 `useFocusTrap` |
| `pnpm test:layout` | 超长场景下条目和输入框都在可见范围内 |
| 手工（`pnpm tauri dev` + fixture 仓库） | 检出、落后基线分支的检出提示、远程分支、worktree、fetch 确认框、自定义命令、文件历史 / Blame 打开到正确文件；SVN 混合 fixture 下入口裁剪正确 |

所有带写操作的手工验证只在临时 fixture 仓库里做（AGENTS.md 开头的总规则）。

## 7. 通读检查后我替用户定下的事（可推翻）

| 问题 | 定为 | 理由 |
|---|---|---|
| 超过 2 万个文件时怎么办 | 修复 `list_tree` 的截断缺陷；面板另开一个命令，上限 20 万 | 用户的项目文件多；后端不改的话，大仓库直接进不了第二步 |
| 点面板外关不关 | 不关，只用 Esc | 与全仓库弹框约定一致，守卫测试不用改，也不会误点到背后的按钮 |
| SVN 菜单里的「TortoiseSVN 钩子…」「纳入更多扩展名…」 | 也放进面板 | 面板的定位是工具栏上能点的都能搜到 |
| 面板执行工具栏动作如何保留确认框 | 把执行逻辑提成 `Toolbar.tsx` 导出的 hook，两边共用 | `askConfirm` 只许在 `Toolbar.tsx`；共用 `busy` 防止并发 |
| 自定义命令失败显示在哪 | RepoTab 的错误条 | 面板执行完已经关闭，没有地方显示悬停说明 |

## 8. 留给实现者决定

- 面板条目从 RepoTab 交到 App 的具体机制（§5.5 的约束内）
- 打分权重、每组截断条数、整体渲染条数
- 条目的图标和二级文字（例如远程分支显示 remote 名）
- 最近使用记录的数据结构
