# 打开还没有提交的仓库（unborn HEAD）

> 2026-12-10。实现日志见同目录 `2026-12-10-unborn-head-decisions.md`。

## 1. 现象

jkk 0.10.6 打开 `git init` 之后、第一次提交之前的仓库，标签页红条：

```text
[git2] UnbornBranch: reference 'refs/heads/master' not found
```

仓库本身没坏，提交一次就能打开。目录下没有 `.svn`，走 `GitBackend`，与 SVN 混合模式无关。

这是设计时就留下的缺口，不是回归：

- `specs/2026-08-04-mygitclient-design.md` 第 8 节「边界情况」：空仓库 → 空态引导，创建第一个 commit
- `plans/2026-08-04-mygitclient-ui-closure-plan.md`「Step 3：空仓库处理」未勾选
- `plans/2026-08-06-graph-lane-rework.md:939`：`repo.head()?` 在空仓库上报错，不在该轮范围
- `e2e/2026-08-04-mygitclient-e2e-checklist.md:39-41`：空仓库部分完成，未实测

## 2. 根因

`repoStore.ts` 的 `openRepo` 依次调 `open_repo → load_graph → read_status → read_worktrees_cmd → read_upstream → read_stashes`。三处假设 HEAD 一定指向提交：

| 调用 | 代码 | 空仓库上 |
|---|---|---|
| `open_repo` | `engine/repo.rs` `repo.head()?` | 报 UnbornBranch，整体打开失败 |
| `load_graph` | `engine/graph.rs` `walk.push_head()?` | libgit2 `revwalk.c:132-137`：非 glob 的 push 遇错返回 -1 |
| `read_upstream` | `engine/upstream.rs` `repo.head()?` | 同第一行 |

其余已能处理：`read_status`（`diff.rs` 用 `repo.head().ok()` 按空树比较）、`refs::collect`（`if let Ok(head)`）、`read_worktrees_cmd`（CLI 输出 40 个 0）、丢弃改动（`ops.rs` 的 `head_is_unborn`）、前端 `workdir.ts`（`headHash` 为空时不插工作区伪行）。

## 3. 目标与非目标

目标：

- 能打开没有提交的仓库：图为空并给出提示，Local Changes 能看到暂存文件，能在 jkk 里做首次提交
- orphan 分支（`git switch --orphan`）同样能打开，其他分支的提交照常显示

非目标：

- SVN 混合仓库的空 HEAD：初始化必定有基线提交，出现空 HEAD 属异常，维持报错，只换成中文
- 空仓库上的建分支、Push：git 自己也做不了，交给 git 原生报错
- 「打开非仓库目录 → 提示 git init」

## 4. 约束：空仓库判定必须正向

`plans/2026-09-12-vcs-abstraction-phase0-decisions.md` 的教训：把「读 HEAD 失败」当空仓库，ref 损坏时也被当空仓库，丢弃改动删了用户文件。

- 只认 libgit2 的 `ErrorCode::UnbornBranch`，其他错误照旧抛出
- 依据：libgit2 1.9.6 `repository.c:2963-2982`，`git_repository_head` 只在 HEAD 是符号引用、且目标 ref 查不到（`GIT_ENOTFOUND`）时改报 `GIT_EUNBORNBRANCH`
- `futils.c:243-245`：ref 路径是目录时也返回 `ENOTFOUND`，所以「HEAD → `refs/heads/svn`，而 `svn/` 是目录」也判为 unborn
- 只改读取路径，不新增写操作

## 5. 方案（A）

后端三处认出 UnbornBranch，返回「空 HEAD」：`head` 为分支名、`headHash` 为空、`headParents` 为空；提交图跳过 `push_head`；上游返回「无上游」。前端只加空态提示和 Amend 禁用。Tauri 命令名、参数、`RepoInfo` 结构都不变。

| 文件 | 改动 |
|---|---|
| `engine/repo.rs` | 新增 `unborn_branch`；`open` 认出 unborn 时给出 `RepoInfo { head: 分支名, head_hash: "", head_parents: [] }` |
| `engine/graph.rs` | unborn 时跳过 `push_head`，分支和 tag 照常 push |
| `engine/upstream.rs` | unborn 时返回 `branch: 分支名, upstream: None, ahead: 0, behind: 0` |
| `vcs/svn.rs` | `impl Vcs for SvnGitBackend` 的 `fn open(&self)`（不是构造函数 `SvnGitBackend::open(path)`）拿到空 `head_hash` 时返回中文错误 |
| `GraphView` | 提交为空时显示提示 |
| `engine/conflicts.ts` `commitGate` | 没有 HEAD 时拒绝 Amend |

首次提交后的刷新：`RepoTab.tsx` 的 `handleCommit` 只刷新 Changes 和提交图，**不读 HEAD**。`headHash` 靠文件监听看到 `refs/heads/<分支>` 被创建后走 `refreshHeadInfo` 更新（去抖约 300 ms）。这段时间里图上已有第一个提交但没有 HEAD 标记，属短暂状态，验收时专门看它会不会补上。

## 6. 任务

| Task | 内容 |
|---|---|
| 0 | 先写会失败的 fixture 测试（`src-tauri/tests/unborn_head.rs`），按 `openRepo` 的整条命令序列跑 |
| 1 | `unborn_branch` + `repo.rs` / `graph.rs` / `upstream.rs` |
| 2 | SVN 混合仓库空 HEAD 返回中文错误，补测试 |
| 3 | 前端空态提示、Amend 禁用，补 vitest |
| 4 | 全量验证 + `pnpm tauri dev` 真实窗口走一遍首次提交 |

Task 0 覆盖的形态：

| 形态 | 期望 |
|---|---|
| 空仓库 + 已暂存文件 | open：`head` 为分支名、`headHash` 空；graph：0 个提交；upstream：无上游；status：staged 列出该文件；worktrees、stashes 不报错 |
| orphan 分支 | open：`head` 为新分支；graph 仍含原分支提交 |
| HEAD → `refs/heads/svn`，存在 `refs/heads/svn/base` | 仍判为 unborn |
| 分支 ref 文件内容是乱码 | open、graph 必须报错 |
| 分支 ref 指向不存在的 oid | open 不得给出空 `headHash`（实测 open 照实交出该 oid，见决策日志 Task 0）；graph 必须报错 |
| 首次提交之后 | `headHash` 非空、`headParents` 空 |

## 7. 文案

- 空态提示：还没有提交。到左侧 Local Changes 暂存文件并提交，图上就会出现第一个提交。
- 混合仓库空 HEAD：当前分支还没有提交，jkk 的 SVN 模式需要至少一个提交。请切回有提交的分支。

## 8. 验收

- [x] `src-tauri` 下 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test` 通过；Task 0 的测试改动前失败、改动后通过
- [x] `pnpm build`、`pnpm test` 通过
- [x] `pnpm tauri dev` 打开临时空仓库：没有红条，图显示空态提示，标题显示分支名
- [x] 暂存并提交：图上出现第一个提交，空态提示消失，HEAD 标记随后出现
- [x] 打开带 orphan 分支的临时仓库：能打开，其他分支的提交照常显示
