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
| 6 接入 App / RepoTab + 手工验证 | 完成 | `src/App.tsx`、`src/components/RepoTab.tsx`、`src/components/useRegisterWhileActive.ts`、`src/engine/paletteEntries.ts`（`RepoPaletteProvider`）、`tests/vitest/useRegisterWhileActive.test.tsx` | 4/4；全量 `pnpm test` 2482 条、`pnpm build`；`pnpm tauri dev`（核对为本 worktree 的 app.exe）+ CDP 在 fixture 仓库上 19 项全过，见下 |
| 7 收尾（全量验证、README、独立 review、PR） | 完成 | `README.md`；review 修复：`src/components/CommandPalette.tsx`、`tests/vitest/CommandPalette.test.tsx` | `pnpm build`；`pnpm test` 130 个文件 2484 条；`pnpm test:layout` 277 条；`cargo fmt --check`、`cargo clippy --all-targets` 无告警；`cargo test` 按二进制分批（`--lib`、`tree`、`commands_are_async`、`diff_large_commit`、`commit_paths`、`svn_git_only_commands`、`unborn_head`）全过，全量没跑（见下） |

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

### Task 6

- **偏离计划**：`RepoPaletteProvider` 放在 `src/engine/paletteEntries.ts`（纯类型），不在 `RepoTab.tsx` 导出：App 只需要类型，不该为此依赖一个组件文件。
- **偏离计划**：「只有活动标签登记」抽成 `useRegisterWhileActive`，单测覆盖切标签（日志 `['A', null, 'B']`，先注销后登记）、全关、卸载。
- **计划没写的坑**：provider 也必须在 RepoTab 的早退之前建（同 Task 4）。用 `useMemo` 建一个稳定对象，三个函数转给 render 末尾写入 `paletteImplRef` 的实现，读到的总是最新状态；仓库还在 Loading、或停在 SVN 初始化向导时实现为空，面板只有仓库组和应用命令。
- **偏离计划**：App 的 Ctrl+P 监听挂在**捕获阶段**，任何控件停止冒泡都拦得住打印；面板打开时把条目和 provider 一起定下来，面板开着期间切标签也不会混进别的仓库的条目。

**手工验证（2026-12-14，`pnpm tauri dev --config` 换 identifier 隔离，CDP 驱动，fixture 在 scratchpad）**，19 项全 PASS：

- Ctrl+P 打开，Esc 关闭。
- 本地分支、远程分支都在；`origin/HEAD` 和当前分支不列；worktree 在。
- 回车检出 `feat/x`，`git branch --show-current` 确认。
- 远程分支建出本地跟踪分支 `feat/remote-only` → `origin/feat/remote-only`。
- 输入 `hist` 进入第二步，标题正确；搜 `login.ts` 第一条是 `src/auth/login.ts`，回车打开它的文件历史。
- Blame 工作区里已删除的 `README.md`：自动退回 HEAD（视图显示「Blame：HEAD」），不报错。
- 从面板执行 Fetch，没有错误条。
- 设置框开着时按 Ctrl+P 不开面板。
- worktree 在新标签打开（标签数 2 → 3）。
- 切到没有提交的仓库：文件历史置灰并写「还没有提交」，不残留上一个仓库的分支。
- 截图核对了两步的外观：命中高亮、置灰原因、远程标记、按钮条。

**没有手工验证、只有单测覆盖的部分**：

- Force push 的原生确认框：CDP 点不到原生框，由 `Toolbar.test.tsx` 覆盖。
- SVN 混合仓库的条目裁剪：由 `paletteEntries.test.ts` 覆盖。
- WebView2 的打印框确实不出现：代码里始终 `preventDefault`，但 CDP 观察不到原生打印预览。
- 从面板执行 Fetch 期间工具栏置灰：本地 bare 仓库的 fetch 太快，观察不到中间态，由 `Toolbar.test.tsx` 覆盖。

### Task 7

**独立 review**（opus，只读）：没有 Critical；1 条 Important，已修复：

- **第二步打完字立刻回车，打开的是防抖前旧列表的第一条**。筛选有 150ms 防抖，`rows` 跟着 `fileQuery` 走，回车取 `rows[index]`。修法：回车时如果输入还没同步到 `fileQuery`，就用 `rankFiles(paths, query, 1)` 就地算出第一名；没命中就不执行。回归用例：「打完字立刻回车（防抖还没到）也打开刚输入的那个文件」「……什么都没命中时不执行」，修复前两条都 RED，修复后 GREEN，全量 2484 条通过。

**reviewer 列为不评判的事项，我的裁定**：

- SVN 更新期间工具栏 git 按钮不置灰：已有行为，不是本 PR 引入，不处理。
- 最近使用不分仓库：只影响排序，不影响能否搜到，不处理。
- 20 万文件没有做「在上次结果里继续筛」：防抖加全量筛选实测 43–60ms，可用。
- 面板里的 worktree 路径可能已不存在：和 WorktreeView 的行为一致。
- 空查询时列出「当前」标签，回车无动作：无害。
- 最近列表自身大小写重复：属于最近列表的存储问题，不在本 PR 范围。
- 提交详情现在会真的列出 2 万个文件：截断修复让原设计终于生效；渲染性能另议。
- WebView2 打印框确实不弹：CDP 验不到，如实标「未验证」。

**推迟的小问题**（未修，记录在案）：

1. 条目在面板打开时定下来，开着期间 Fetch 结束了，Pull/Push 仍显示「正在执行」，要关掉重开。只会更保守，不会并发。
2. `paletteImplRef` / `svnFlowRef` 在 render 里赋值，和 useFocusTrap.ts 的约定不一致；目前没有用并发特性，实际无害。
3. 已读完的标签再走进早退分支（loading 且没有提交、或 svn_not_initialized）时不清空 `paletteImplRef`，面板会拿到旧条目。路径很窄。
4. 右键菜单开着时按 Ctrl+P，面板照开，菜单留在下面；Esc 会把两者一起关掉。
5. 文件列表读取失败后，同一次打开里不能重试，要关掉重开。
6. CommandPalette.test.tsx 有 act() 警告，不影响结果。
7. SVN 更新、交付执行中，面板把 Fetch、Stash 也置灰，比工具栏严。

**`cargo test` 没跑全量**：已知后台跑会被内存回收，前台单条命令又有 10 分钟上限。所以只跑了碰到 `tree` 的测试二进制，以及 lib 单元测试。本 PR 的 Rust 改动只有 `tree.rs` 和新增的命令注册。
