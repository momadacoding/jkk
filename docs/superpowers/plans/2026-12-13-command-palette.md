# 命令面板（Ctrl+P）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 按 Ctrl+P 弹出命令面板，搜仓库 / 分支 / worktree / 命令并回车执行；「文件历史…」「Blame…」进入第二步只搜文件。

**Architecture:** 纯逻辑（匹配打分、排序、条目构造、快捷键判断）放 `src/engine/`；`CommandPalette.tsx` 是一个普通 `dialog-overlay` 弹框，由 App 打开；当前活动的 RepoTab 通过一个 provider 把仓库相关条目和执行函数交给 App。所有执行都调用原入口的处理函数。后端只修 `list_tree` 截断缺陷并加一个 `list_head_files` 命令。

**Tech Stack:** React 18 + TypeScript（vitest、@testing-library/react）、Rust + git2（cargo test）、Playwright 布局测试。

**Spec:** `docs/superpowers/specs/2026-12-13-command-palette-design.md`

## Global Constraints

- 不新增 npm 包或 crate。
- 不改任何现有 Tauri 命令的签名；新命令必须写 `#[tauri::command(async)]`（`src-tauri/tests/commands_are_async.rs` 会查）。
- `askConfirm(` 只能出现在 `src/components/Toolbar.tsx`（`dialogGuards.test.ts`）。
- 面板组件带 `dialog-overlay`：遮罩上不挂事件；组件内不 `addEventListener('key…')`、不写 `'Escape'`；Esc 走 `useFocusTrap(ref, onEscape)`。
- 新弹框必须同时在 `tests/layout/scenarios.ts` 和 `tests/layout/harness.tsx` 加场景，并跑 `pnpm test:layout`。
- 上限：`list_tree` 仍为 `20_000`；`list_head_files` 为 `200_000`。
- 组名文案：`仓库`、`分支`、`worktree`、`命令`。命令文案：`文件历史…`、`Blame…`、`打开仓库…`、`设置`。
- 置灰原因文案：没有提交时 `还没有提交`。截断提示：`文件太多，只列出了前 ${n} 个`。读取中：`正在读取文件列表…`。
- 新文件里 `src/` 内用相对路径导入，`tests/` 里用 `@/`；单引号、尾随逗号；注释中文、写为什么。
- 所有 git 写操作的手工验证只在临时 fixture 仓库里做。
- 执行前在本目录建 `2026-12-13-command-palette-decisions.md`（AGENTS.md §2.1），每完成一个 Task 更新。

## Review Focus

1. **远程的 `origin/HEAD` 符号引用**：不应作为可检出的远程分支出现（检出它会建出叫 `HEAD` 的本地分支）。→ Task 3 加测试。
2. **从面板执行 Push 时工具栏正在跑 Fetch**：面板里的工具栏命令要显示执行中并置灰，不能并发。→ Task 3（`toolbarBusy` 置灰）+ Task 4（共用 `busy`）加测试。
3. **切换标签后打开面板**：只能看到当前活动标签的分支，旧标签的条目不能残留。→ Task 6 加测试。
4. **路径里有反斜杠、大小写不同的同一仓库**（Windows）：最近仓库里与已开标签是同一路径的不应列两次。→ Task 3 用 `samePath` 去重并加测试。
5. **20 万个文件时每敲一个字符的耗时**：要可用（目标单次筛选 < 30ms）。→ Task 2 加一个性能断言（宽松阈值），Task 5 输入防抖兜底。

---

### Task 1: 后端：修 `list_tree` 截断缺陷，加 `list_head_files`

**Files:**
- Modify: `src-tauri/src/engine/tree.rs:25-45`
- Modify: `src-tauri/src/commands/tree.rs`
- Modify: `src-tauri/src/lib.rs:278`（注册命令）
- Modify: `src/engine/types.ts`（导出 `TreeListing`）、`src/components/CommitDetailView.tsx:112`（删本地 interface，改为导入）
- Modify: `src/store/repoStore.ts`（加 `listHeadFiles`）
- Test: `src-tauri/tests/tree.rs`

**Interfaces:**
- Produces（Rust）：`pub fn list_tree_with_limit(path: &str, rev: &str, max: usize) -> Result<TreeListing>`；`pub const MAX_HEAD_FILES: usize = 200_000;`；`list_tree(path, rev)` = `list_tree_with_limit(path, rev, MAX_ENTRIES)`；命令 `list_head_files(path: String) -> Result<TreeListing, GitError>` 读 `"HEAD"`。
- Produces（TS）：`export interface TreeListing { paths: string[]; truncated: boolean }`（`src/engine/types.ts`）；`export function listHeadFiles(path: string): Promise<TreeListing>`（`src/store/repoStore.ts`）。

- [ ] **Step 1: 写失败测试**（复用 `tree.rs` 里的 `repo()`，它的 HEAD 有 3 个文件）

```rust
#[test]
fn list_tree_at_exact_limit_is_not_truncated() {
    let dir = repo();
    let l = tree::list_tree_with_limit(&p(&dir), "HEAD", 3).unwrap();
    assert_eq!((l.paths.len(), l.truncated), (3, false));
}

#[test]
fn list_tree_over_limit_returns_first_n_and_marks_truncated() {
    let dir = repo();
    let l = tree::list_tree_with_limit(&p(&dir), "HEAD", 2).unwrap(); // 以前这里是 Err
    assert_eq!((l.paths.len(), l.truncated), (2, true));
}

#[test]
fn list_tree_of_empty_tree_is_empty() {
    // git init + commit --allow-empty
    let l = tree::list_tree_with_limit(&p(&dir), "HEAD", 3).unwrap();
    assert!(l.paths.is_empty() && !l.truncated);
}
```

- [ ] **Step 2: 跑测试确认失败**：`cd src-tauri && cargo test --test tree`，预期编译失败（`list_tree_with_limit` 不存在）。
- [ ] **Step 3: 实现**：回调在 `paths.len() >= max` 时置 `truncated = true` 并返回 `Abort`；`walk` 返回 `Err` 且 `truncated` 为真时视为正常结束，其余 `Err` 照常 `?`。加命令、注册、TS 类型与 store 函数（`invoke<TreeListing>('list_head_files', { path })`）。
- [ ] **Step 4: 验证**：`cargo fmt --check`、`cargo clippy --all-targets`、`cargo test --test tree --test commands_are_async` 全过；`pnpm build` 过。
- [ ] **Step 5: Commit** `fix(tree): 文件超过上限时返回截断列表而不是报错，加 list_head_files`

---

### Task 2: 匹配、排序、快捷键（纯逻辑）

**Files:**
- Create: `src/engine/commandPalette.ts`
- Test: `tests/vitest/commandPalette.test.ts`

**Interfaces:**
- Consumes: `SearchKeyEvent`（`src/engine/commitSearch.ts`）、`FileHistoryTab`（`src/engine/fileHistory.ts`）。
- Produces:

```ts
export type PaletteGroup = 'repo' | 'branch' | 'worktree' | 'command'
export const GROUP_LABEL: Record<PaletteGroup, string> // 仓库 / 分支 / worktree / 命令
export const GROUP_ORDER: PaletteGroup[]               // repo, branch, worktree, command
export type PaletteAction =
  | { kind: 'run'; run: () => void }
  | { kind: 'pick-file'; tab: FileHistoryTab }
export interface PaletteEntry {
  id: string            // 全局唯一，最近使用按它记：'repo:<path>'、'branch:<name>'、'cmd:fetch' …
  group: PaletteGroup
  label: string
  detail?: string
  disabledReason: string | null
  action: PaletteAction
}
export interface Match { score: number; positions: number[] } // positions 是 label 内的下标
export function fuzzyMatch(query: string, text: string): Match | null
export function rankEntries(
  entries: readonly PaletteEntry[], query: string, recent: readonly string[],
  opts?: { perGroupWhenEmpty?: number; limit?: number },
): { entry: PaletteEntry; match: Match | null }[]
export function rankFiles(paths: readonly string[], query: string, limit: number): { path: string; match: Match }[]
export function touchRecent(recent: readonly string[], id: string, max?: number): string[]
export function paletteKey(e: SearchKeyEvent): boolean // 是不是「打开面板」
```

- [ ] **Step 1: 写失败测试**，至少这些用例：
  - `fuzzyMatch('fl', 'feat/login')` 命中；`fuzzyMatch('lf', 'feat/login')` 为 null；大小写不敏感。
  - 单词开头加分：`fuzzyMatch('fl','feat/login').score > fuzzyMatch('fl','afxlx').score`；驼峰：`'lf'` 命中 `loginForm` 的分数高于 `'lf'` 命中 `alfa`。
  - 连续命中加分：`'log'` 在 `login` 的分数高于在 `l_o_g`。
  - `rankEntries` 按 label 搜：`'pull'` 排第一的是 label 为 `Pull` 的命令。
  - 按组名缩小：`'分支 log'` 命中 label `feat/login` 的分支条目，不命中 label 为 `login-service` 的仓库条目。
  - 同分时 `recent` 里靠前的排前面；再同分按 `GROUP_ORDER`。
  - 空查询：每组最多 `perGroupWhenEmpty` 条，`recent` 里的优先。
  - 置灰条目照样出现在结果里。
  - `rankFiles`：文件名部分命中加分——`'login'` 时 `src/auth/login.ts` 排在 `login/readme.md` 之前（前者命中 basename 开头且更短的文件名）；结果不超过 `limit`。
  - 性能：20 万条形如 `dir${i%500}/sub${i%37}/file${i}.ts` 的路径，`rankFiles(paths, 'file123', 50)` 耗时 < 300ms（宽松阈值，防退化到指数级）。
  - `touchRecent`：移到最前、去重、截到 `max`（默认 20）。
  - `paletteKey`：`Ctrl+p` / `Ctrl+P` / `Meta+p` 为真；带 Shift 或 Alt 为假；`isComposing` 为假；俄文布局 `{ key: 'з', code: 'KeyP', ctrlKey: true }` 为真；AZERTY 上 `{ key: 'a', code: 'KeyP' }` 为假（规则同 `windowSearchKey`）。
- [ ] **Step 2: 跑测试确认失败**：`pnpm vitest run tests/vitest/commandPalette.test.ts`，预期模块不存在。
- [ ] **Step 3: 实现**。打分：子序列贪心匹配，每个命中字符 +1，紧接上一个命中 +5，命中单词开头（下标 0，或前一字符是 `/ - _ . 空格`，或小写→大写）+8，第一个命中的位置越靠前越好（减 `firstIndex * 0.1`）。`rankEntries` 先对 label 匹配，不命中再对 `${GROUP_LABEL} ${label}` 匹配并整体减 10 分（`positions` 此时为空）。`rankFiles` 对整个路径匹配，basename 内的命中额外 +3。
- [ ] **Step 4: 验证**：上面的 vitest 全过。
- [ ] **Step 5: Commit** `feat(palette): 命令面板的匹配、排序与快捷键判断`

---

### Task 3: 条目构造（纯逻辑）

**Files:**
- Create: `src/engine/paletteEntries.ts`
- Test: `tests/vitest/paletteEntries.test.ts`

**Interfaces:**
- Consumes: Task 2 的 `PaletteEntry`；`RepoTabInfo`、`RecentRepo`（`session.ts`）；`RefPointer`、`Worktree`（`types.ts`）；`Capabilities`；`visibleToolbarActions`、`planToolbarAction`、`showsSvnUpdate`、`ToolbarAction`；`CustomCommand`；`samePath`（`path.ts`）。
- Produces:

```ts
export function repoEntries(
  tabs: readonly RepoTabInfo[], activeId: string | null, recent: readonly RecentRepo[],
  h: { activate: (id: string) => void; open: (path: string) => void },
): PaletteEntry[]
export function appCommandEntries(h: { openRepo: () => void; openSettings: () => void }): PaletteEntry[]

export interface RepoScope {
  refs: readonly RefPointer[]
  head: string
  worktrees: readonly Worktree[]
  currentPath: string
  capabilities: Capabilities
  hasHead: boolean
  toolbarBusy: boolean          // 工具栏执行中（busy !== null || svnBusy）
  svnBlockedReason: string | null
  checkBlockedReason: string | null
  hasHooks: boolean             // onOpenHooks 存在
  hasExtensions: boolean        // onOpenExtensions 存在
  customCommands: readonly CustomCommand[]
}
export interface RepoHandlers {
  checkout: (name: string) => void
  checkoutRemote: (shortName: string) => void
  openWorktree: (path: string) => void
  runToolbar: (action: ToolbarAction, ctrl: boolean) => void
  svnUpdate: () => void
  svnDeliver: () => void
  checkBaseline: () => void
  openHooks: () => void
  openExtensions: () => void
  runCustom: (id: string) => void
}
export function repoScopeEntries(s: RepoScope, h: RepoHandlers): PaletteEntry[]
```

- [ ] **Step 1: 写失败测试**：
  - `repoEntries`：已开标签各一条（当前活动的也列，`detail` 标「当前」）；最近仓库里 `exists === false` 的不列；与已开标签 `samePath` 相同的（`C:\\Repo\\a` vs `c:/repo/a`）不重复列。
  - `repoScopeEntries`：当前分支不列；`origin/HEAD` 不列；`capabilities.remotes === false` 时没有远程分支、没有 Fetch/Pull/Push；`worktrees === false` 时没有 worktree；当前 worktree（`samePath(currentPath)`）不列。
  - 工具栏命令每个动作两条（普通 + Ctrl 变体），label 取 `planToolbarAction(action, ctrl, head).label`（例如 `Fetch`、`Fetch all`、`Force push`）；`toolbarBusy` 时全部 `disabledReason === '正在执行'`。
  - SVN 仓库（`NO_GIT_ONLY_CAPABILITIES`）：有 `更新`、`交付`、`体检基线…`；`hasHooks` 时有 `TortoiseSVN 钩子…`；`hasExtensions` 时有 `纳入更多扩展名…`；`svnBlockedReason` 非空时更新 / 交付 / 纳入更多扩展名置灰且原因即该字符串；`checkBlockedReason` 只影响体检基线。
  - 自定义命令按配置各一条，id 重复也各自成条（entry id 带序号）。
  - `文件历史…`、`Blame…` 两条，`action.kind === 'pick-file'`，`tab` 分别为 `history`、`blame`；`hasHead === false` 时 `disabledReason === '还没有提交'`。
  - 调用某条的 `action.run()` 时转到对应 handler，参数正确（检出传短名 `feat/x`，远程传 `origin/feat/x`）。
- [ ] **Step 2: 跑测试确认失败**：`pnpm vitest run tests/vitest/paletteEntries.test.ts`。
- [ ] **Step 3: 实现**。
- [ ] **Step 4: 验证**：该测试全过。
- [ ] **Step 5: Commit** `feat(palette): 按仓库能力构造命令面板条目`

---

### Task 4: 工具栏执行器与自定义命令提到 RepoTab 共用

**Files:**
- Modify: `src/components/Toolbar.tsx`
- Modify: `src/components/CustomCommandBar.tsx`
- Modify: `src/store/customCommandsStore.ts`（导出返回类型）
- Modify: `src/components/RepoTab.tsx`（`<Toolbar>` 传入 runner 和 customCommands）
- Test: `tests/vitest/Toolbar.test.tsx`

**Interfaces:**
- Produces（都在 `Toolbar.tsx` 导出）：

```ts
export interface ToolbarRunner {
  busy: ToolbarAction | null
  updating: boolean
  delivering: boolean
  run: (action: ToolbarAction, ctrl: boolean) => Promise<void>  // 含 Force push 的 askConfirm
  svnUpdate: () => Promise<void>
  svnDeliver: () => Promise<void>
}
export function useToolbarRunner(opts: {
  branch: string
  onRun: (command: string, args: Record<string, unknown>) => Promise<void>
  onSvnUpdate?: () => Promise<void>
  onSvnDeliver?: () => Promise<void>
}): ToolbarRunner
```
- `ToolbarProps` 新增可选 `runner?: ToolbarRunner`：传了就用它，没传就用组件内部调用的 `useToolbarRunner`（两者都无条件调用 hook，现有测试不用改挂载方式）。
- `ToolbarProps` 新增必填 `customCommands: CustomCommandsApi`；`CustomCommandBar` 改为接 `custom: CustomCommandsApi`，不再自己调 `useCustomCommands()`。`export type CustomCommandsApi = ReturnType<typeof useCustomCommands>`（`customCommandsStore.ts`）。

- [ ] **Step 1: 写失败测试**（追加到 `Toolbar.test.tsx`）：
  - 外部传入的 runner 处于 `busy: 'fetch'` 时，Fetch/Pull/Push/Stash 按钮全部 disabled，Fetch 显示 `…`。
  - 用 `renderHook(useToolbarRunner)` 调 `run('push', true)` 时会调用 `askConfirm`（`vi.mock('@/engine/confirm')`），返回 false 时不调 `onRun`；执行期间 `busy === 'push'`，结束后回到 null。
  - 现有用例补上 `customCommands` 桩对象后照常通过。
- [ ] **Step 2: 跑测试确认失败**：`pnpm vitest run tests/vitest/Toolbar.test.tsx`。
- [ ] **Step 3: 实现**：把 `run`、`busy`、`updating`、`delivering` 及 SVN 两个按钮的 `setUpdating/finally` 逻辑搬进 hook；RepoTab 顶层调用一次 `useToolbarRunner` 和一次 `useCustomCommands`，传给 `<Toolbar>`，同时供 Task 6 的面板 provider 使用。
- [ ] **Step 4: 验证**：`pnpm build`、`pnpm test` 全过（含 `dialogGuards.test.ts`：`askConfirm(` 仍只在 `Toolbar.tsx`）。
- [ ] **Step 5: Commit** `refactor(toolbar): 执行器与自定义命令提到 RepoTab，给命令面板共用`

---

### Task 5: `CommandPalette` 组件、样式、布局场景

**Files:**
- Create: `src/components/CommandPalette.tsx`
- Modify: `src/styles.css`
- Modify: `tests/layout/scenarios.ts`、`tests/layout/harness.tsx`
- Test: `tests/vitest/CommandPalette.test.tsx`

**Interfaces:**
- Consumes: Task 2 的 `rankEntries`、`rankFiles`、`PaletteEntry`、`GROUP_LABEL`；Task 1 的 `TreeListing`；`useFocusTrap`、`inputSearchKey`、`toErrorMessage`。
- Produces:

```ts
export interface CommandPaletteProps {
  entries: readonly PaletteEntry[]
  recent: readonly string[]
  /** 进入第二步时调用一次；null 表示没有打开的仓库（不会出现 pick-file 条目）。 */
  listFiles: (() => Promise<TreeListing>) | null
  /** 选中文件后调用。 */
  onPickFile: (path: string, tab: FileHistoryTab) => void
  /** 执行了某条（含选文件），父组件据此更新最近使用并关闭面板。 */
  onDone: (entryId: string) => void
  onClose: () => void
}
export function CommandPalette(props: CommandPaletteProps): JSX.Element
```

- [ ] **Step 1: 写失败测试**（`// @vitest-environment jsdom`）：
  - 打开时输入框有焦点；输入 `pull` 后第一条高亮的是 `Pull`。
  - ↓ / ↑ 移动高亮，首尾不循环；Enter 调用高亮条目的 `run`，并以其 id 调 `onDone`。
  - 置灰条目：显示原因文字；Enter 和点击都不调用 `run`。
  - 组词中（`isComposing: true`）的 Enter 不执行。
  - 选 `文件历史…` → 标题变为 `文件历史 ─ 选文件`、输入框清空、`listFiles` 被调一次；读取未完成时显示 `正在读取文件列表…`；完成后输入 `login`，Enter 调 `onPickFile('src/auth/login.ts', 'history')` 和 `onDone('cmd:file-history')`。
  - 第二步 Esc 回第一步且恢复第一步原来的输入；再 Esc 调 `onClose`。第二次进入第二步不再调 `listFiles`。
  - `truncated: true` 时底部显示 `文件太多，只列出了前 2 个`（桩数据 2 条）。
  - `listFiles` reject 时列表区显示错误文字，不抛异常。
- [ ] **Step 2: 跑测试确认失败**：`pnpm vitest run tests/vitest/CommandPalette.test.tsx`。
- [ ] **Step 3: 实现**：结构 `div.dialog-overlay > div.dialog.palette`（ref 交给 `useFocusTrap(ref, onEscape)`，`onEscape` 按步骤回退或关闭）；输入框 `onKeyDown` 只处理 ↑ ↓ 和 `inputSearchKey` 的 Enter；选中项 `scrollIntoView({ block: 'nearest' })`；命中字符用 `<mark>` 高亮。第二步输入用 150ms 防抖后再调 `rankFiles`。整体最多渲染 50 条。样式：`.palette` 顶部居中（`align-self: flex-start; margin-top: 10vh`），宽 `min(640px, 90vw)`，列表区 `overflow-y: auto`。
- [ ] **Step 4: 布局场景**：`scenarios.ts` 加 `{ id: 'palette-long', component: 'CommandPalette' }`；`harness.tsx` 加 `'palette-long'`：50 条结果，含 300 字符的分支名、带长原因的置灰条目。
- [ ] **Step 5: 验证**：`pnpm build`、`pnpm test`（含 `dialogGuards.test.ts`）、`pnpm test:layout` 全过。
- [ ] **Step 6: Commit** `feat(palette): 命令面板组件与两步选文件`

---

### Task 6: 接到 App 和 RepoTab

**Files:**
- Modify: `src/App.tsx`
- Modify: `src/components/RepoTab.tsx`
- Test: `tests/vitest/paletteProvider.test.ts`（如抽出纯函数）或在 `CommandPalette.test.tsx` 补用例

**Interfaces:**
- Consumes: Task 2–5 的全部导出；`listHeadFiles`（Task 1）；`workdirHistoryInfo`、`historyTargetForWorkdir`（`fileHistory.ts`）；`anyDialogOpen`（`useFocusTrap.ts`）。
- Produces:

```ts
// RepoTab.tsx 导出
export interface RepoPaletteProvider {
  entries: () => PaletteEntry[]                 // 调用时按最新 state 现算
  listFiles: () => Promise<TreeListing>
  openFile: (path: string, tab: FileHistoryTab) => void
}
// RepoTab 新 prop
onPaletteProvider?: (p: RepoPaletteProvider | null) => void
```

- [ ] **Step 1: RepoTab**：
  - 把 `<BranchView onCheckout>` 的内联箭头抽成具名 `checkoutLocal(name)`，BranchView 和 provider 共用。
  - provider 用 ref 读最新 state，`entries()` 调 `repoScopeEntries`；`listFiles` = `listHeadFiles(state.path)`；`openFile` 用 `workdirHistoryInfo(path, state.status, state.conflicts)` 得 `blameRev`，再 `openFileHistory(historyTargetForWorkdir(path, blameRev, tab))`。
  - `useEffect`：`active` 为真时 `onPaletteProvider(provider)`，cleanup 和 `active` 变假时 `onPaletteProvider(null)`。
- [ ] **Step 2: App**：
  - `const [palette, setPalette] = useState(false)`；`recentIds = useRef<string[]>([])`；`providerRef = useRef<RepoPaletteProvider | null>(null)`。
  - window `keydown`：`paletteKey(e)` 为真时先 `e.preventDefault()`（防 WebView2 打印），然后 `!anyDialogOpen()` 才 `setPalette(true)`。面板已开时什么都不做。
  - 打开时 entries = `repoEntries(...)` + `providerRef.current?.entries() ?? []` + `appCommandEntries(...)`；`listFiles` = provider 存在时 `providerRef.current.listFiles`，否则 null。
  - `onDone(id)`：`recentIds.current = touchRecent(recentIds.current, id)`，关闭面板。
- [ ] **Step 3: 测试**：给「切标签后 provider 只来自活动标签」补一个用例。做法由实现者定：把「收到 provider 时按 active 过滤」写成纯函数测试，或用 RTL 渲染两个假 RepoTab。
- [ ] **Step 4: 验证**：`pnpm build`、`pnpm test` 全过。
- [ ] **Step 5: 手工验证**（`pnpm tauri dev`，确认跑的是本 worktree 的二进制；只用临时 fixture 仓库）：
  - Ctrl+P 打开，不出打印框；其他弹框开着时 Ctrl+P 不开面板、也不出打印框。
  - 检出本地分支；远程分支建本地跟踪分支；worktree 在新标签打开；Fetch；Force push 弹确认框；从面板执行 Fetch 期间工具栏按钮置灰。
  - 文件历史 / Blame 打开到正确文件；工作区里已删除的文件，Blame 退回 HEAD。
  - 新建空仓库（`git init`）：文件历史条目置灰为「还没有提交」。
  - SVN 混合 fixture：没有 fetch/pull/push、远程分支、worktree；有更新 / 交付 / SVN 菜单三项。
  - 空状态页（无标签）：只有仓库组和「打开仓库… / 设置」。
- [ ] **Step 6: Commit** `feat(palette): Ctrl+P 接入 App 与仓库标签`

---

### Task 7: 收尾

- [ ] **Step 1**：全量验证 `pnpm build`、`pnpm test`、`pnpm test:layout`；`src-tauri/` 下 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`（按测试二进制分批，每批 < 10 分钟）。
- [ ] **Step 2**：README 加「命令面板（Ctrl+P）」一节，写能搜什么、两步选文件、Esc 关闭（AGENTS.md §9.3）。
- [ ] **Step 3**：独立 review（`/code-review` 或独立 subagent），按 AGENTS.md §13；高危问题修完。
- [ ] **Step 4**：更新决策日志；push，开 Draft PR（正文按 §2 模板，引用 spec / plan / decisions）。
