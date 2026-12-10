# 2026-12-10-unborn-head 实现日志

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 0 失败测试 | 完成 | `src-tauri/tests/unborn_head.rs` | 改动前 3 个空 HEAD 形态失败（`UnbornBranch`），3 个损坏/首提交护栏通过 |
| 1 后端三处 | 完成 | `engine/repo.rs`、`engine/graph.rs`、`engine/upstream.rs` | `unborn_head` 6/6；`fixtures`、`upstream`、`refs`、`svn_graph_contract` 无回归 |
| 2 SVN 中文报错 | 完成 | `vcs/svn.rs`、`tests/svn_backend.rs` | `svn_backend` 37/37 |
| 3 前端 | 完成 | `engine/workdir.ts`、`engine/conflicts.ts`、`GraphView.tsx`、`LocalChangesView.tsx`、`RepoTab.tsx`、`styles.css`；vitest 三个文件 | 新增 9 条 vitest 改动前失败 6 条、改动后全过 |
| 4 全量验证 + 真实窗口 | 完成 | — | 见下方 Task 4 |

## 决策条目

### 全局

- **偏离计划**：无。
- **计划的错误**：原报告第 6.2 节写「提交成功后现有流程会重新调用 open_repo 刷新 HEAD」。实际 `RepoTab.tsx` 的 `handleCommit` 只刷新 Changes 和提交图，HEAD 靠文件监听更新。计划第 5 节已改正。原报告第 6.1 节「`SvnGitBackend::open`」有歧义，应是 `impl Vcs` 里的 `fn open(&self)`。
- **两套 unborn 判定，有意不合并**：读取侧新增的 `repo::unborn_branch` 用 libgit2；`ops.rs` 已有的 `head_is_unborn` 用 git CLI（`symbolic-ref` + `show-ref`）。AGENTS.md §6.2 要求不拿 libgit2 的行为推断 git CLI，丢弃改动是写路径，继续用 CLI 判定；读取路径用 libgit2 判定，与它读 HEAD 的方式一致。
- **为什么安全（全局）**：只改读取，不新增写 git 的操作。只认 `ErrorCode::UnbornBranch`，ref 损坏形态继续报错，由 Task 0 的测试固化。

### Task 0

- **计划的错误**：计划第 6 节写「分支 ref 指向不存在的 oid → open 和 graph 必须报错」。实测 `open` 不报错：`head()` 解析得出 oid，父提交用 `find_commit(..).ok()` 读、读不出按空（原有行为）。安全要求真正落在「不能给出空 `head_hash`」，测试按此断言：`open` 成功时 `head_hash` 必须等于那个 oid；`load_graph` 必须报错。
- **计划没写的坑**：测试按前端 `openRepo` 的整条命令序列跑（`open_repo → load_graph → read_status → read_worktrees_cmd → read_upstream → read_stashes`），不只测 `engine::repo::open`。`read_stashes` 在空仓库上返回空列表，原报告标的「推断未实测」现已实测。
- **实测确认**：HEAD → `refs/heads/svn` 而 `svn/` 是目录时，libgit2 报的确实是 `UnbornBranch`（改动前的失败信息即 `reference 'refs/heads/svn' not found`）。

### Task 1

- **偏离计划**：`repo::open` 没有调 `unborn_branch` 再调一次 `head()`，而是直接对 `repo.head()` 的结果 `match`，HEAD 只读一次。graph、upstream 用 `unborn_branch`。
- **计划没写的坑**：`graph::load` 末尾原有 `commits.is_empty()` 时返回 `empty_repo` 错误（2026-08 UI 收尾计划方案 B 的遗留），前端没有任何地方接这个错误码。跳过 `push_head` 之后图为空成了合法结果，删掉这段，`GitError` 导入随之去掉。
- **计划没写的坑**：clone 一个空远程得到的仓库，unborn 的 `master` 已配好 `branch.master.remote`。`read_upstream` 在 unborn 时一律按「无上游」，界面上不显示上游。分支没提交就没有 ahead/behind 可算，属可接受；首次提交后按原逻辑读出上游。
- **为什么安全**：`unborn_branch` 对非 `UnbornBranch` 的错误原样抛出；乱码 ref、指向不存在对象的 ref 两个护栏测试继续通过。

### Task 2

- **偏离计划**：无。错误码 `svn_unborn_head`。改在 `impl Vcs for SvnGitBackend` 的 `fn open(&self)`。
- **为什么安全**：混合仓库改动前在同一位置就报 `UnbornBranch`（英文），现在换成中文，打开流程在第一步中断的行为不变。
- **TDD 记录**：这条测试与实现同轮写成，没有单独跑出「改动前失败」。改动前同一路径报的是 `git2` / `UnbornBranch`，Task 0 已实测，断言的错误码 `svn_unborn_head` 在改动前不存在。

### Task 3

- **偏离计划**：
  - 空态提示不由 GraphView 自己判断，而是拆成纯函数 `unbornGraphHint`（`src/engine/workdir.ts`）由 RepoTab 算好传入 `emptyHint`。只看「图为空」会在每次打开仓库时闪一下：`openRepo` 先写 HEAD、再读图，中间图是空的。拿后端给的空 `headHash` 当前提，正常仓库不会闪。
  - Amend 做了两层：`commitGate` 加参数 `hasHead`（默认 true），勾着 Amend 又没有 HEAD 时拦下并说明；勾选框在没有 HEAD 且没勾时禁用。已经勾着的（勾完才切到 orphan 分支）仍能取消，不会卡死。
- **为什么安全**：新增参数和 prop 都有默认值（`hasHead = true`、`emptyHint` 可不传），现有调用点行为不变。

### Task 4

- **全量验证**：`pnpm build` 通过；`pnpm test` 126 个文件 2398 条全过；`cargo fmt --check` 通过（先跑 `cargo fmt` 格式化了两处新代码）；`cargo clippy --all-targets` 无告警（修了一处 `err().expect()` → `expect_err`）；`cargo test --lib` 262 条中 `process_holders::tests::live::a_process_that_does_not_hold_the_root_is_left_alone` 失败一次，单独重跑 9/9 通过。这是真实进程的 live 测试，本次没碰该模块，按偶发处理；133 个集成测试二进制按三批前台跑完，全过。
- **真实窗口**（`pnpm tauri dev --config` 换 identifier 隔离，CDP 驱动；确认运行的是本 worktree 的 `src-tauri\target\debug\app.exe`；fixture 仓库建在 scratchpad）：
  - 空仓库：无红条，路径栏 `@ master`，图显示空态提示，0 行
  - Local Changes：Staged 列出 `a.txt`、Unstaged 列出 `b.txt`，Amend 勾选框禁用
  - 首次提交后：无红条，空态提示消失，图上 1 个提交 + 工作区伪行，HEAD 标记 1 处，Amend 恢复可用。计划第 5 节说的「HEAD 靠文件监听更新」在 2.5 秒内完成
  - orphan 分支：无红条，路径栏 `@ side`，图显示 master 的 1 个提交，没有 HEAD 标记，不显示空态提示
- **清理**：dev 进程已停，`%APPDATA%` 和 `%LOCALAPPDATA%` 下的隔离配置目录已删。

### 独立 review（`/code-review high`）

- **发现（important）**：空仓库里点侧边栏的 worktree 报红条「worktree "x" 的 HEAD (0000000) 不在当前提交图中」。`read_worktrees_cmd` 对 unborn HEAD 给 40 个 0，`RepoTab.tsx` 的 `handleSelectWorktree` 在图上找不到它就报错。空仓库打不开时到不了这条路径，本次改动让它变得可达。
- **计划没写的坑**：计划第 2 节只把 `read_worktrees_cmd` 列为「已能处理」（命令本身不报错），没看它的结果被前端怎么用。
- **修复**：新增纯函数 `isUnbornHead`（`src/engine/workdir.ts`，认 40 个 0 和空串），`handleSelectWorktree` 遇到它只切到提交图，不定位、不报错。`tests/unborn_head.rs` 补断言固定 `head` 是 40 个 0；vitest 补 2 条（先失败后通过）。其余读 worktree `head` 的地方（`sidebarLink.ts`）只做匹配、不报错，不用改。
- **复验**：`pnpm build`、`pnpm test`（2400 条）、`cargo fmt --check`、`cargo test --test unborn_head` 通过；真实窗口里空仓库点 worktree：无红条，空态提示仍在。
