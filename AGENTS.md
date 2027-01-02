[MUST][HIGHEST PRIORITY] 本项目是一个 Git 客户端，开发和调试过程中禁止把任何真实仓库当试验场。所有涉及 git 写操作的验证（commit、branch、checkout、stage、discard、stash、worktree、remote 等）必须在**临时 fixture 仓库**中进行，参照 `src-tauri/tests/fixtures.rs` 的做法。禁止在本仓库、用户其他仓库或用户当前打开的仓库上执行 `reset --hard`、`clean -fd`、`checkout -- .`、`branch -D`、`push --force`、`worktree remove`、`rebase`、`stash drop/clear`、`gc --prune` 等破坏性命令，除非用户在当前对话中针对**该条具体命令和目标仓库**明确批准（唯一例外：§4.5 合并后清理本会话自己的 worktree 与分支，条件逐条满足才适用）。笼统的「测试一下 / 验证一下 / 继续」不构成授权。破坏性命令失败或表现异常后必须立即停止，禁止现场修正、重试或追加命令；只能基于现有证据评估影响、如实披露，并重新取得明确授权。

# AI Agent 规范

> 适用于 mygitclient 仓库中的 AI coding agent（Claude Code、Codex、Cursor、Windsurf、GitHub Copilot 等）。本文件的目标是让 agent 的行为可审计、可回滚、可验证，而不是制造流程噪音。

## 0. 优先级与适用范围

规则优先级如下：

1. 用户在当前对话中的明确指令
2. 本 `AGENTS.md`
3. 本文件通过 `@path` 引用的仓库内规范文件
4. 仓库现有代码、README、脚本和测试

当规则之间冲突时，按上述优先级执行，并在回复中指出冲突点和采用的规则。

本文件中的 `MUST` 是硬约束；`SHOULD` 是默认做法，只有在有明确理由时才可偏离，并需要说明原因。

## 1. 核心工作原则

### 1.1 修改权限

- MUST：除非用户当前任务明确要求修改文件，或用户已经选择了方案，否则不要直接改代码、文档、配置或依赖。
- MUST：如果任务是「review / 分析 / 解释 / 给方案」，只输出结论和方案，不修改文件。
- MUST：如果任务是「帮我改 / 直接修 / 实现这个 / 创建 PR」，视为已授权执行相应范围内的修改。
- MUST：不要创建 git commit、tag、branch、push 或 PR，除非用户明确要求。
- SHOULD：对明显的一行级别拼写、注释、文档小修，可以在用户明确让你修改该文件时直接处理，但仍要报告 diff 摘要。

### 1.2 Diff 粒度

- MUST：保持最小可审查 diff。不要把无关重构、格式化和业务修改混在一起。
- MUST：不要重命名 Tauri 命令名、`invoke` 参数、导出结构或前端 store 的公共接口，除非任务明确要求。
- MUST：不要引入新依赖（npm 或 crate），除非先说明必要性、替代方案、风险，并获得用户确认。
- SHOULD：优先沿用现有技术栈、目录结构、命名风格和错误处理模式。

### 1.3 先读后改

修改前必须先阅读相关代码、测试、配置和文档。禁止只看报错或截图就开始改。

必须优先以这些信息为事实来源：

1. 仓库代码和测试（`src/`、`src-tauri/src/`、`src-tauri/core/src/`、`tests/vitest/`、`src-tauri/tests/`）
2. `package.json` scripts 与 `src-tauri/Cargo.toml`
3. README、`docs/superpowers/` 下的 spec / plan / e2e 文档
4. 实际命令输出（含真实 `git` 命令在 fixture 仓库中的行为）
5. 官方文档（Tauri 2、git2-rs、git 本身）的真实响应

### 1.4 Subagent 与模型使用

- MUST：禁止使用 `haiku` 模型执行任何任务（实现、审查、脚本、检索等一律不允许）。该模型能力不足，产出不可靠。
- SHOULD：需要委派 subagent 时，默认使用 `opus`；仅在明确判断任务简单且用户认可时才降级到 `sonnet`。
- SHOULD：多数情况下优先由主会话（opus）直接施工，而不是拆分 subagent，除非用户明确要求用 subagent。

## 2. 每轮修改后的汇报格式

每完成一轮有意义的修改后，必须输出如下 checkpoint。这里的「提交」是变更摘要，不代表执行 `git commit`。

```markdown
## Change checkpoint

### Summary
- What changed:
- Why:

### Files changed
- `path/to/file`: role of this change

### Validation
- Commands run:
- Result:
- If not run, reason:

### Risks / follow-ups
- Risk:
- Follow-up:
```

当用户要求准备 PR 时，输出：

```markdown
## PR title
<type(scope): summary>

## Summary
- ...

## Test plan
- [x] Command actually run and passed
- [ ] Not verified: reason

## Suggested commit message
<type(scope): summary>

- What: ...
- Why: ...
- Impact/Test: ...
```

### 2.1 多 Task 计划必须落地实现日志

§2 的 checkpoint 是**说给用户听的**，只活在对话里；上下文压缩、会话中断、`/compact` 失败都会让它消失。跨多轮的实现工作必须另有**落库的**记录。

- MUST：执行 `docs/superpowers/plans/` 下的计划，或任何**预计 ≥3 个 Task / 会跨多轮**的实现工作时，在计划同目录建 `<计划文件名>-decisions.md`，且**在动第一个 Task 之前建好**。
- MUST：该文件包含且仅包含两部分：
  1. **进度总账表** —— 每个 Task 的状态、产出文件、验证结果。**每完成一个 Task 立即更新**。
  2. **决策条目** —— 按 Task 分节记录。
- MUST：决策条目至少覆盖这四类，缺一类视为记录不完整：

  | 类型 | 记什么 |
  |---|---|
  | 偏离计划 | 实际做法与计划不一致的地方**和原因**。review 按此逐条核对 |
  | 计划的错误 | 计划里写错的代码、命令、断言。修正后写清错在哪，避免下一个人再踩 |
  | 计划没写的坑 | 实现时才暴露的约束、git 真实行为、Tauri/libgit2 的实际形状 |
  | 为什么这么改是安全的 | 尤其涉及破坏性 git 操作、数据丢失风险、跨平台路径行为时的论证与验证范围 |

- MUST：本文件随实现进同一个 PR，是 review 的输入，不是事后补的总结。
- MUST：**没有 commit 时更要写**。用户未放行 commit 的分支无法靠 `git log` 恢复，进度总账是唯一的状态来源。
- SHOULD：走 `superpowers:subagent-driven-development` 时，它自带的 `<workspace>/progress.md` ledger 可替代进度总账；但该 workspace 是 git-ignored 的 scratch、不进 PR，**决策条目仍必须落在 `docs/` 下**。走 `superpowers:executing-plans`（主会话直接施工）时该技能不提供 ledger，两部分都由本规则兜底。
- SHOULD：文件名与计划文件对齐（`2026-08-06-foo.md` → `2026-08-06-foo-decisions.md`），便于 review 时配对。

## 3. 方案阶段

- MUST：已定位、实现路径明确的 bug 修复默认按 TDD 直接修复：先补可复现的失败测试，再做最小修改并完整验证；不要为了 bug 修复强制走 spec → plan 文档流程。
- MUST：仅当任务存在多种实现路径、影响面不清晰、涉及数据丢失风险或 git 行为变化，或用户明确要求设计文档时，先给方案，不直接修改。
- SHOULD：superpowers 的 spec → plan 流程只用于 feature、重构或架构级工作；用户在当前对话中明确要求「直接修」时，以用户指令覆盖该默认流程。
- MUST：无论是否进入方案阶段，都必须遵守 worktree/分支、先读后改、失败测试、验证门槛和 checkpoint 汇报要求。

推荐格式：

```markdown
### 问题分析
说明症状、已确认事实、疑似根因和仍不确定的信息。

### 解决方案

| 方案 | 做法 | 优点 | 缺点 | 影响范围 |
|---|---|---|---|---|
| A | ... | ... | ... | ... |
| B | ... | ... | ... | ... |

### 推荐
推荐方案 X，因为 ...
```

如果用户已经明确指定实现方式，直接执行，不重复询问。

## 4. Git / Worktree / PR 工作流

> 本仓库主干分支是 `master`（不是 `main`）。

### 4.1 默认规则

- MUST：禁止在 `master` 分支或主工作区上直接开发功能或修复普通 bug。
- MUST：功能开发、较大 bug 修复、重构必须在**独立 worktree** 中进行；仅切独立分支但仍在主工作区改代码不被接受。
- MUST：worktree 必须在**动第一行代码之前**创建并切入；禁止先在 `master` / 主工作区改完再切分支或 worktree 补救（事后挪动 commit 不算合规）。
- MUST：**「切入」指 session 的工作目录或 workspace root 真的变成该 worktree**。Claude Code 必须使用 `EnterWorktree`；其他 agent 若提供等价的会话级 worktree/workspace 切换能力，应使用其原生入口；若没有 `EnterWorktree` 工具，不要求调用不存在的工具，但必须用该 agent 可用的方式让 session 的真实工作目录或 workspace root 位于目标 worktree。
- MUST：只用 `git worktree add` 建出目录、给单次命令设置 `workdir`、在 shell 中临时 `cd`、使用 `git -C <worktree>`，或跨目录绝对路径远程读写，**都不算会话级切入**，属违规——这些做法不会改变 session 的真实工作目录，后续相对路径命令仍可能静默打到主工作区。
- MUST：切入后所有实现、验证和 git 操作都在当前 worktree 内进行；禁止再用 `git -C <其他 worktree>` 或跨 worktree 绝对路径修改文件。
- MUST：**未切入的自检信号**——statusline 显示的目录仍是启动目录，或 `Get-Location` / `pwd` 的实测值不在目标 worktree 内。出现任一信号立即停止实现，先用当前 agent 可用的会话级入口切入再继续；没有 `EnterWorktree` 本身不构成违规。
- MUST：**每个任务开新分支**。已合并进 `master` 的分支不得继续堆新提交；开工前先确认当前分支状态（是否已合并、是否落后 `master`），需要时从最新 `master` 重新切分支。
- SHOULD：worktree 目录放在仓库内的 `.worktrees/`（已在 `.gitignore` 中）。Claude Code 的 `EnterWorktree` 默认建在 `.claude/worktrees/`，该路径也已在 `.gitignore` 中。
- SHOULD：`EnterWorktree` 生成的分支名固定为 `worktree-<name>`，与 §4.4 的 `feat/` `fix/` 约定不一致，属已知取舍，可接受。
- SHOULD：例外仅限一行级别的拼写、注释、文档小修（参见 1.1），这类可在当前位置直接处理，无需单独 worktree。
- MUST：所有功能分支通过 PR 合并到 `master`，不要直接 push 到 `master`。
- MUST：创建 PR 默认为 Draft（`gh pr create --draft`）；仅当用户明确要求创建正式（ready）PR 时才省略 `--draft`。
- MUST：**独立 review 门槛**：走 PR 流程的改动合并前，必须由**独立于本 PR 实现者的人或 agent** 完成一次 review（实现者的自查不满足该门槛，self-merge 不被接受）。可用 `/code-review`、独立 review subagent 或 Codex 二次意见满足。review 按 §13 rubric 执行，发现的高危问题合并前必须修复。下面的纯文档例外与发版提交例外不受此门槛约束。
- MUST：**纯文档提交例外**：仅新增或修改文档（改动完全落在 `docs/**`、`*.md`），允许直接在 `master` 分支提交并 push，无需 worktree、无需 PR。此例外**只适用于文档，不适用于任何代码改动**；一旦同一提交夹带任何代码变更，例外立即失效，必须回到 worktree + 分支 + PR 流程。
- MUST：**发版提交例外**：只改版本号的发版提交，允许直接在 `master` 提交并 push，随后打 `v*` tag，无需 worktree、无需 PR。**这三步一律由 `scripts/release.ps1` 完成，不得手工执行**（§4.6）。改动范围严格限于：`package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json` 的 `version` 字段，`src-tauri/Cargo.lock` 中本 crate（`app`）那一条的版本号，以及用 `node scripts/gen-notices.mjs` 重新生成的 `THIRD_PARTY_NOTICES.md`。同一提交夹带任何其他改动，例外立即失效。
  - 理由：版本号不改变行为，它可能出的错（清单与 tag 不一致、许可清单过期、tag 不在 master、编不过或测试挂）都由 release workflow 在构建前拦住，走 PR 只多一道形式。
  - 提交前本地至少跑 `node scripts/gen-notices.mjs --check`；§5.2 的两侧门槛由 release workflow 在 CI 上执行，并以那次 run 的实际结论为准（tag 构建在同一提交已有成功预检时跳过测试，这时以那次预检 run 为准）。
  - commit、push、打 tag 仍需用户在当前对话中明确要求（§1.1）。CI 失败时修复走正常的 worktree + PR 流程；删除已推送的 tag 重打属破坏性操作，需单独授权，优先改发下一个补丁版本号。
- MUST：本仓库**没有 PR 门禁 CI**。唯一的 workflow 是 `.github/workflows/release.yml`，它只在**打 `v*` tag** 或手动触发时运行，`push` 和 `pull_request` 都不会触发它。因此针对 PR 或分支改动，禁止宣称「CI 通过」或等待 CI 结果；所有验证必须本地实际执行并如实报告（见 §5）。只有在真的打了 tag、且实际查看过那次 run 的结论之后，才可以引用 CI 结果。

### 4.2 开始代码修改前的自检

涉及代码修改时，**在动第一行代码之前**先确认：

```text
- 当前分支 / worktree：
- 当前分支是否已合并进 master（已合并的分支不得继续堆提交）：
- 是否允许在当前位置修改（master 或主工作区一律不允许开发）：
- 目标 worktree（必须在改动前已创建并切入）：
- Claude Code 是否已用 EnterWorktree 切入；其他 agent 是否已用自身可用的会话级方式切入：
- `Get-Location` / `pwd` 实测值或 workspace root 是否就在该 worktree 内：
- 是否存在未提交改动：
```

### 4.3 Worktree 安全规则

- MUST：不要在 session 中删除当前所在 worktree。
- MUST：清理 worktree 前必须先 `cd` 回主仓库目录。
- MUST：禁止在系统临时目录（`/tmp`、`%TEMP%`）创建长期 worktree；一次性 fixture 仓库不受此限（见 §8）。
- MUST：创建 worktree 后立刻运行 `git log --oneline -3`，确认基点 commit 正确。
- MUST：写入文件后运行 `git status --short` 或 `git diff --name-only`，确认改动落在目标 worktree。
- MUST：一旦发现改动写错 worktree，立即停止实现，先恢复归属，再继续。
- MUST：`git worktree prune`、`git worktree remove`、`git branch -D` 属破坏性操作，执行前必须先跑 `git worktree list` 记录当前状态，且只允许清理**本会话自己创建的** worktree。
- MUST：同一仓库可能同时开着多个 agent 会话。发现并发会话时，禁止执行仓库级清理（`prune`、批量删分支、`reset`）——一侧 prune 撞上另一侧删 worktree 会导致 worktree 注册与分支丢失。

### 4.4 Commit 规范

只有在用户要求提交时才执行 commit。提交前必须通过 §5 的必要检查。

Commit message 格式：

```text
<type>(<scope>): <summary>

- What: ...
- Why: ...
- Impact/Test: ...
```

`scope` 使用模块名，例如 `graph`、`branch`、`worktree`、`diff`、`stash`、`toolbar`、`engine`。

禁止使用 `update`、`fix things`、`harden flow` 等无法判断行为的描述。

### 4.5 合并后清理

本仓库用 squash 合并，分支提交永远不进 `master` 历史，`git branch --merged` 认不出已合并的分支；合并后没人清理，残留分支只能事后逐个查 PR、比内容，还会和并发会话的清理撞车。所以清理放在合并的那一刻做。

- 远端：仓库已开启 GitHub 的 `deleteBranchOnMerge`（2026-11-08 起），PR 合并后 head 分支自动删除；叠加 PR 的 base 分支被删后，GitHub 会把上层 PR 自动改指向 `master`。不需要再手动 `push --delete` 刚合并的分支。
- MUST：**谁合并谁清理**。会话在当前对话中合并了自己的 PR 后，下列条件**全部**满足时，可直接清理本会话用 `EnterWorktree` 建的那个 worktree 和本地分支，不需要再单独授权：
  1. 用本会话刚合并的 **PR 编号**（不是分支名：同名分支可能开过更早的 PR）执行 `gh pr view <编号>`，确认 `state` 为 `MERGED`、`baseRefName` 为 `master`
  2. 清理前一刻用 `git rev-parse <分支>` 取本地 tip，等于该 PR 的 `headRefOid`（合并之后没有新提交）
  3. 该 worktree 的 `git status --porcelain --ignored=matching` 里，除了能重新生成的依赖与构建产物（`.gitignore` 里的 `node_modules/`、`dist/`、`src-tauri/target/` 等）和 `.claude/settings.local.json`，没有别的条目——untracked 和被忽略的文件都会被 remove 一起删掉
- MUST：§4.3 的前置照做：执行前先跑 `git worktree list` 记录状态。只清理自己这一个 worktree 不属于 §4.3 禁止的仓库级清理，有并发会话时也可以做；但 `prune`、批量删分支仍然禁止。
- MUST：清理用 `ExitWorktree` 的 `remove`。squash 合并后分支提交不在 `master` 上，它会拒绝并列出这些提交；**核对列出的正是该 PR 的提交**之后，才可以带 `discard_changes: true` 重新调用。没有 `ExitWorktree` 的 agent：先回到主工作区，再 `git worktree remove <路径>`、`git branch -D <分支>`；`-D` 不会再核对提交，条件 2 必须在紧挨着它之前刚做过。
- MUST：上述条件任何一条不满足，或任何一条清理命令失败（例如 Windows 上 `git worktree remove` 在 `node_modules` 上报 `Directory not empty`、留下半删的目录），立即回到文件开头的总规则：停下、如实报告、等授权，不重试、不手动补删。
- MUST：例外只覆盖**本会话自己建的**那一个 worktree 和分支，不顺手清理别的。
- SHOULD：用户在 GitHub 页面上合并、或合并的会话没来得及清理时，用 `pwsh -NoProfile -File scripts/stale-branches.ps1` 盘点。它只读，只打印建议的清理命令；执行这些命令仍需用户授权，有并发会话时逐条执行、不要批量。
- SHOULD：磁盘吃紧（编译报 `LNK1318`、空间不足）时，用 `node scripts/worktree-targets.mjs` 盘点各 worktree 的 `src-tauri/target`（只读，用法见 README「清理 worktree 的编译产物」）。`--clean` 只删构建产物、不碰 git，被 lock 的 worktree 一律不删；但它会让别的 worktree 下次全量重编，执行前先在当前对话里征得用户同意。
- MUST：worktree 只用于建它的那个分支。验证、模拟合并这类实验放到 scratch 目录的临时 fixture 里做，不要在已有 worktree 里 `checkout` 别的分支——目录名和分支对不上之后，没人能判断里面的东西还要不要。
- SHOULD：尽量不用叠加 PR。必须用时先合下层、再合上层；先把上层合进下层分支，上层的内容就只能跟着下层的 squash 间接进 `master`，事后很难核对。

### 4.6 CI 按分钟收费

本仓库是私有仓库，GitHub Actions 按分钟计费，`windows-latest` runner 按 **2 倍**计（README「发布」）。CI 时间就是钱，能在本地验证的不上 CI。

- MUST：**发版只走 `pwsh -NoProfile -File scripts/release.ps1 -Version X.Y.Z -Publish`**。它先对发版提交跑一次预检，绿了才打 tag，tag 构建查到同一提交的成功预检就跳过测试。手工 commit 版本号、手工 `git tag` + `git push` 会让全量测试跑在 tag 构建里：2026-12-07 的 v0.10.7 就这样跑了约 100 分钟（约 200 计费分钟），当时正常约 45 分钟。改发 GPUI 版之后多了 `gpui/` 的检查和编译，耗时以第一次发版的实际结果为准。
- MUST：agent 不得自己执行会额外触发或重跑 workflow 的命令：建 `v*` tag（`git tag v…`）、推 tag（`git push` 带 `--tags` / `--follow-tags` / `--mirror`，或 refspec 里有 `v…` / `refs/tags/`）、`gh workflow run`、`gh run rerun`、`gh release create`、`gh api` 打 `/dispatches` 或 `/rerun*`。`release.ps1` 内部发出的这些命令不受此限。
- MUST：确实要绕开脚本（脚本本身坏了、要补跑某一步）时，说明原因，交给用户自己在输入框用 `!` 运行，不由 agent 执行。
- MUST：CI 失败时先看日志、在本地复现并修复，**不要为「再试一次」re-run**；同一提交、同一 workflow 再跑一遍结论不会变（README「发布」）。例外只有 GitHub 侧的偶发网络 / API 错误（`Check preflight` 查预检、下载依赖时的 5xx）：这时由**用户**在 Actions 页面点 re-run（README「发布」），agent 只负责指出是哪一种、为什么不是真失败。
- MUST：报告 CI 耗时时同时给出计费分钟数（Windows 按实际分钟 × 2）。
- 强制方式：受版本控制的 `.claude/settings.json` 挂了 PreToolUse hook `scripts/ci-guard.mjs`，Claude Code 在 Bash / PowerShell 工具里执行上述命令会被直接拒绝；规则与用例见 `tests/vitest/ciGuard.test.ts`。其他 agent 没有这层 hook，按本节自觉执行。改动这份拦截清单时同步改本节。hook 用的是**会话启动目录**（`$CLAUDE_PROJECT_DIR`）里的脚本与配置：从主工作区启动、再 `EnterWorktree` 的会话跑的是主工作区那份，所以主工作区要保持在最新的 `master`；脚本缺失时 hook 报错但**不拦**（Claude Code 把非 0 退出当非阻断错误）。

## 5. 验证规则

### 5.1 代码修改后必须验证

修改代码后，必须按实际改动的范围执行验证。前端和 Rust 两侧的命令是分开的，改了哪侧就必须跑哪侧。

| 修改类型 | 必须验证 |
|---|---|
| 前端 TS/React 运行时代码（`src/**`） | `pnpm build`（含 `tsc` 类型检查）、`pnpm test` |
| 前端测试代码（`tests/vitest/**`） | `pnpm test` |
| Rust 代码（`src-tauri/src/**`、`src-tauri/core/**`） | 在 `src-tauri/` 下：`cargo fmt --check`、`cargo clippy --all-targets`、`cargo test` |
| Rust 测试（`src-tauri/tests/**`） | `cargo test` |
| GPUI 前端（`gpui/**`，独立 workspace，工具链 1.100） | 在 `gpui/` 下：`cargo fmt --all --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test` |
| 提交图布局（`src/engine/{owners,layout,paths,laneBranch,refPills,workdir}.ts` 或 `gpui/view/src/graph/**`） | 上面对应一侧的检查，外加 TS / Rust 对照：`gpui/view/parity/README.md`。过渡期两边必须同步改 |
| Tauri 命令签名 / `tauri.conf.json` / `capabilities/**` | 前后端两侧全跑，并实际启动 `pnpm tauri dev` 确认相关 invoke 真的通 |
| UI / 样式 | 在真实窗口或 Vite dev server 现场验证，见 §6.1；合并前还要用户真实验收，见 §5.4 |
| 弹框及其样式（`.dialog*`、新增或改动 `src/components/*Dialog.tsx`、`SvnInitWizard`） | 额外跑 `pnpm test:layout`（有头 Edge，量按钮是否够得着）；测试代码 `tests/layout/**` 同样跑它 |
| 文档 / AI 规范 | markdown 格式和链接合理性；无需跑完整代码测试，除非改动影响代码 |

已知的覆盖盲区，必须如实说明、不得当作已验证：

- MUST：本仓库**没有配置任何 lint 工具**（无 eslint / oxlint / prettier / biome）。禁止声称「lint 通过」。前端唯一的静态检查是 `pnpm build` 里的 `tsc`。
- MUST：`tsconfig.json` 的 `include` 只有 `src`，**`tests/vitest/**` 不在 `tsc` 覆盖范围内**。测试文件的类型错误只会在 `pnpm test` 运行时暴露，不要用 `pnpm build` 通过来推断测试类型正确。
- MUST：**新增弹框要在 `tests/layout/scenarios.ts` 与 `harness.tsx` 里加一个超长场景**，两处缺一处 `pnpm test` 的 `dialogGuards.test.ts` 都会失败。动态清单不进原生确认框（`askConfirm`）：它的布局不归我们管，布局测试也量不到。
- MUST：`pnpm test:layout` 不在 `pnpm test` 里，也没有 CI，只在本地按上表手动跑；它量的是 Edge，不是 Tauri 真实窗口。`tests/layout/**` 的类型检查（`tsconfig.layout.json`）也只在这条命令里跑，`pnpm build` 不查它。

交付时必须报告实际执行命令及结果。如果某项未配置或无法执行，必须说明原因。

### 5.2 提交 / PR 前门槛

在执行 `git commit`、`git push`、`gh pr create` 或宣称「已完成」前，必须完成并通过对应侧的检查：

```text
前端：pnpm build → pnpm test
Rust：cargo fmt --check → cargo clippy --all-targets → cargo test
GPUI（gpui/ 下）：cargo fmt --all --check → cargo clippy --all-targets -- -D warnings → cargo test
```

只在用户明确要求跳过时可跳过，并必须说明风险。

### 5.3 环境前置失败处理

当检查失败指向环境问题（Rust 工具链缺失、`git` 不在 PATH、构建缓存损坏、网络拉取 crate 失败等）时，不要直接判定为代码缺陷。先查找并复用仓库已有的入口和文档（README「环境要求」「开发启动」章节）。

禁止完整输出或读取 `.env`、`.env.*`、`mcp.json`、secret、key、pem 等敏感文件。

### 5.4 界面改动必须由用户真实验收

适用于任何会改变用户所见或操作方式的改动：`src/components/**`、`src/styles.css`、`gpui/**` 的界面代码，以及会改变显示结果的 `src/engine/**`、`src/store/**`、后端改动。按有没有可见变化判断，不按文件目录判断；拿不准就算。

- MUST：**用户在真实窗口里看过并明确说通过，才算完成**。在此之前 PR 保持 Draft，不得合并，也不得宣称「已完成」，只能说「待验收」。自动化测试、截图、独立 review 和 agent 自查都不能代替；事先说过的「测试过了就合并」也不算验收通过。只有用户针对这次改动明确说不用验收，才可以跳过。
- MUST：交付验收前，agent 先跑完 §5.1 的检查，再**主动把应用启动好**（Tauri 版 `pnpm tauri dev`，GPUI 版在 `gpui/` 下启动），不要等用户来问。确认窗口没有退出、跑的是当前 worktree 的代码，并告诉用户窗口标题，免得和已安装的版本弄混。
- MUST：同时给一份简单的测试用例：
  - 不超过 5 步，每步写清「点哪里」和「应该看到什么」；bug 修复的第一步就是用户当初遇到的场景。
  - 写明用哪个仓库。只看不写的可以用用户自己的仓库；涉及 git / SVN 写操作的，必须事先建好临时 fixture 仓库并给出完整路径。
  - 说明哪些步骤 agent 已经在真实窗口里走过，哪些没有。
- MUST：验收没通过就修，修完重新启动并重新给用例。验收通过后又改了可见效果的，要重新验收。
- MUST：验收结果写进 PR 的 Test plan；没验收时写 `- [ ] 待用户验收`。
- SHOULD：等验收时继续做其他不依赖它的工作，不要整个停下来。

## 6. Debugging / Troubleshooting

### 6.1 UI bug

涉及页面显示、样式、滚动、图形渲染（commit graph）、布局时：

- MUST：先在真实界面复现，再下结论。Tauri 窗口（`pnpm tauri dev`）与浏览器打开 Vite dev server 的表现可能不同，涉及 Tauri API 的问题必须在 Tauri 窗口里验证。
- MUST：优先采集客观证据：viewport、devicePixelRatio、关键元素 rect、scroll/client/offset 尺寸、className 或 computed style、console 与错误。
- MUST：没有 DOM/CSS/console 证据前，不要声称根因已定位。
- MUST：修复前优先补能稳定失败的回归测试；`src/engine/**` 的布局/路径/选择逻辑是纯函数，绝大多数图形缺陷都能在 `tests/vitest/` 里断言，不要因为「是视觉问题」就跳过测试。
- MUST：视觉相关的验证（布局、滚动、滚动条、渲染外观）禁止使用 headless 浏览器。headless Chromium 使用 overlay 滚动条且渲染路径与真实浏览器不同，会让滚动条挤压、闪现等视觉缺陷漏检。headless 仅允许用于纯逻辑/数据断言。

### 6.2 git 行为问题

本项目的绝大多数 bug 最终是「对 git 真实行为的假设错了」，而不是代码写错了。

- MUST：先在 fixture 仓库里用真实 `git` 命令复现该场景，记录实际输出，再修改解析或业务逻辑。
- MUST：文档、记忆与实测行为冲突时，以实测为准，并在决策日志里显式记录差异。
- MUST：区分 libgit2（读取）与 git CLI（写入）两条路径的语义差异。两者在 refs 解析、merge base、ignore 规则、大小写敏感上都可能不一致，不要拿一侧的行为推断另一侧。
- MUST：将已确认的真实行为固化为最小回归测试（Rust 侧放 `src-tauri/tests/`）。
- MUST：涉及 `--` 分隔符、空 pathspec、空参数列表时格外小心——git 会把空 pathspec 当成「全部」，这类边界已经造成过误伤整个仓库的 discard（见 `src-tauri/src/commands/ops.rs`）。任何构造 git 参数的改动都必须覆盖空输入用例。

## 7. 技术栈与代码风格

### 7.1 工具链

- MUST：Node 侧使用 `pnpm`，不要使用 npm 或 yarn。
- MUST：Rust 侧使用 `cargo`，Tauri 版的命令在 `src-tauri/` 目录下执行；GPUI 前端（迁移中）是独立 workspace，命令在 `gpui/` 下执行，用它自己的 `rust-toolchain.toml`。
- MUST：新增依赖（npm 包或 crate）前先征得用户确认。
- MUST：不要引入 ghost dependency；代码 import 的库必须显式存在于 `package.json` 或 `Cargo.toml`。

常用命令仅作参考，必须以实际 scripts 为准：

```bash
pnpm install
pnpm tauri dev      # 启动完整桌面应用
pnpm dev            # 只起 Vite dev server
pnpm build          # tsc + vite build
pnpm test           # vitest run
```

```bash
cd src-tauri
cargo test
cargo clippy --all-targets
cargo fmt --check
```

### 7.2 前端 TypeScript / React

- MUST：`tsconfig.json` 已开启 `strict`、`noUnusedLocals`、`noUnusedParameters`，不要为了让编译通过而放宽这些选项或加 `any` / `@ts-ignore`。
- SHOULD：新加的导入跟随所在文件已有的写法（相对路径或 `@/` 别名）；文件里已经两种都有的（如 `RepoTab.tsx`），跟随其中较多的那种。新文件：`src/` 内用相对路径，`tests/` 里用 `@/`（2026-11-16 统计：`src/` 相对 270 处 / `@/` 75 处，`tests/vitest/` `@/` 151 处 / 相对 50 处）。不为统一写法单独改动已有导入。原来的 MUST「一律 `@/`」与代码库多数写法冲突，第 82 号 issue 选了改规则而不是迁移代码。
- MUST：`@/` 别名配置在 `tsconfig.json`、`vite.config.ts`、`vitest.config.ts` 三处；改别名必须三处同步。
- SHOULD：单引号、尾随逗号。
- SHOULD：纯逻辑（布局、路径、选择、路径解析、错误映射）放 `src/engine/`，保持无 React 依赖、可直接单测；组件只做渲染与事件绑定。

### 7.3 Rust / Tauri

- MUST：**改 `#[tauri::command]` 的签名必须前后端同步**。Tauri 会把 Rust 的 `snake_case` 参数名转成 JS 侧的 `camelCase`（例如 `start_point` → `invoke('create_branch', { startPoint })`）。这层转换没有编译期检查，写错只会在运行时静默失败或报参数缺失，因此签名改动必须实际跑一次 `pnpm tauri dev` 验证该命令。
- MUST：`src-tauri/core/`（crate `jkk-core`）不得依赖 `tauri` 或任何 `tauri-plugin-*`。它是 Tauri 应用和以后 GPUI 前端共用的引擎（`docs/superpowers/specs/2026-12-19-gpui-migration-design.md`）；只服务 Tauri 的逻辑放在 `src-tauri/src/`，例如全局快捷键的校验在 `desktop.rs`。应用要用的引擎函数必须是 `pub`，`pub(crate)` 跨 crate 看不见。由 `src-tauri/tests/core_no_tauri.rs` 用 `cargo tree` 检查传递依赖（tauri*、tao、wry、webview2-com），违反时 `cargo test` 失败。
- MUST：读取走 libgit2（`git2`），写入走 git CLI，这是本项目的既定分工，不要在没有说明理由的情况下切换某个操作的实现路径。
- MUST：所有 git CLI 调用统一经过现有的 `run_git` 封装，不要新写一套进程调用；错误必须映射为 `crate::error::GitError`，不要向前端抛裸字符串。
- MUST：`cargo clippy --all-targets` 的告警要处理掉，不要用 `#[allow(...)]` 掩盖，除非在注释里说明理由。
- SHOULD：注释用中文，解释「为什么」而不是「做了什么」，与现有代码保持一致。

### 7.4 命名约定

| 类型 | 格式 | 示例 |
|---|---|---|
| React 组件 | `PascalCase.tsx` | `BranchView.tsx` |
| 前端 engine 模块 | `camelCase.ts` | `fileSelection.ts` |
| 前端 store | `camelCaseStore.ts` | `repoStore.ts` |
| 前端测试 | `<模块名>.test.ts` | `layout.test.ts` |
| Rust 模块 / 文件 | `snake_case.rs` | `remote_branch.rs` |
| Tauri 命令 | `snake_case` | `create_branch` |
| 变量/函数（TS） | `camelCase` | `getCommitById` |
| 常量（TS） | `UPPER_SNAKE_CASE` | `MAX_GRAPH_LANES` |

### 7.5 架构分层

```text
React 组件 (src/components)
    ↓
状态与副作用 (src/store)
    ↓
纯逻辑引擎 (src/engine)
    ↓  invoke
Tauri 命令 (src-tauri/src/commands)
    ↓
git 引擎 (src-tauri/core/src/engine，crate jkk-core)
    ↓
libgit2 (读) / git CLI (写)
```

跨层调用需要有明确理由。不要让组件直接 `invoke`，也不要在 `src/engine/` 里引入 React 或 Tauri API。

## 8. 测试规则

- MUST：新增功能或行为变化必须补充或更新测试。
- MUST：bug 修复应先补能复现问题的失败测试；确实不适合测试时说明原因。
- MUST：测试应覆盖 failure path、边界值、空输入、`null` / `undefined`、并发刷新、仓库状态异常（detached HEAD、无提交的新仓库、冲突中、rebase 中）。
- MUST：**所有涉及 git 写操作的测试必须自建临时 fixture 仓库**，参照 `src-tauri/tests/fixtures.rs`；禁止依赖本仓库自身、用户的仓库或任何仓库外的固定路径。测试结束必须清理临时目录。
- MUST：测试命名必须与实际覆盖的场景一致。名为「覆盖 X」的测试若测的不是 X 的真实形态，属**虚假信心**，review 视为阻断问题。
- SHOULD：纯函数逻辑优先在 `tests/vitest/` 里覆盖（快、稳定）；只有真正需要 git 行为的才放 Rust 集成测试。
- SHOULD：组件的**状态与交互**缺陷（弹框状态串味、按钮禁用、键盘处理）用 React Testing Library 写组件测试：文件名 `<组件名>.test.tsx`，文件头写 `// @vitest-environment jsdom`，全局环境仍是 node。jsdom 不渲染布局，**不能**替代 §6.1 要求的视觉验证。范例见 `tests/vitest/ConfirmDialog.test.tsx`。
- SHOULD：跨平台路径行为（Windows 反斜杠、盘符、大小写不敏感）是本项目的高发缺陷区，涉及 `src/engine/path*.ts` 与 Rust 路径处理的改动应显式覆盖 Windows 形态的输入。

## 9. 文档规则

### 9.1 文档位置

- MUST：除 `README.md` 外，不要在仓库根目录新增文档。
- MUST：项目文档放入 `docs/` 下的合适目录。
- MUST：创建文档前先搜索现有文档，优先更新而不是新建。
- MUST：不要创建重复文档或只为简单实现创建文档。

现有结构：

```text
docs/
└── superpowers/
    ├── specs/    # 设计规格文档
    ├── plans/    # 实现计划（配套 <计划名>-decisions.md，见 §2.1）
    └── e2e/      # E2E 验证清单
```

### 9.2 文档命名与格式

- SHOULD：`specs/`、`plans/`、`e2e/` 下沿用现有的 `YYYY-MM-DD-<主题>.md` 命名。
- MUST：标题层级正确，代码块标注语言。
- MUST：技术术语保留英文，主体说明用中文。
- SHOULD：能用表格、流程图、ASCII 图更清楚表达时，优先使用结构化表达。

### 9.3 与代码强相关的说明

- MUST：对话中已向用户说明的操作流程、已知限制、回滚方式，应固化进对应文档，不要等用户追问。
- MUST：与代码强相关的文档随代码进同一 PR。
- MUST：README 是对外主索引，改动了环境要求、启动命令、目录结构时必须同步更新。

## 10. 输出与脚本交付

- MUST：对话中的命令和脚本默认不超过一屏，长脚本落地到 `scripts/`。
- MUST：本项目主要在 Windows 上开发。PowerShell 脚本使用 `$ErrorActionPreference = 'Stop'` 并显式检查外部命令的 `$LASTEXITCODE`；Shell 脚本包含 `set -Eeuo pipefail`、错误 trap、步骤日志。
- MUST：交付 shell 脚本前至少执行 `bash -n <script>`。
- MUST：构造命令时避免不安全插值，尤其是反引号、`$()` 和用户提供的仓库路径（路径可能含空格和非 ASCII 字符）。
- MUST：文档只保留脚本入口和使用说明，完整脚本以文件为唯一事实来源，避免双维护。

## 11. 敏感信息保护

禁止完整读取或输出以下文件内容：

- `.env`、`.env.*`
- `mcp.json`
- `*credentials*`、`*secret*`
- `*.pem`、`*.key`
- `~/.gitconfig` 中的凭据段、`~/.git-credentials`
- SSH 私钥（`~/.ssh/id_*`）

允许的做法：

- 只检查文件是否存在
- 只读取非敏感字段或 key 列表
- 让用户自查具体值
- 必要时脱敏显示

另外：本项目会读取用户任意仓库的内容。MUST：调试时不要把用户仓库里的提交信息、文件内容、远程地址等原样大段贴进对话或文档，只保留定位问题所必需的最小片段。

### 11.1 工作单位相关内容（硬性要求）

用户在工作机上用本客户端管理工作项目，使用报告、现场日志、截图都来自那里。这些内容一旦写进仓库，就会跟着 git 历史永久留存。

- MUST：仓库里的任何地方都不得出现与用户工作单位相关联的内容，包括代码、注释、测试、文档、脚本、commit message、PR 标题与正文、分支名。具体包括：
  - 单位名、产品名、项目名
  - 同事的姓名与账号
  - 工作项目里真实的文件名、目录名、类名、模块名、功能名
  - 真实的提交说明、提交 hash、SVN revision 号
  - 服务器地址、内网主机、工作机上的本地路径
  - 工作机上安装的软件
- MUST：**近似改写也算违规。** 给真实名字改个前后缀、换个同义词，或者保留原来的结构和语义（例如 `XxxMgr.lua` 改成 `XxxView.lua`），都视同原文。一律换成没有含义的占位：`Code/A.cs`、`Alpha.lua`、`alice`、`r1240`、`1a2b3c4`。同一事物的占位在全仓库保持一致。
- MUST：把使用报告、现场日志写进测试或文档之前，先把上面这些标识符换成占位。只保留复现问题所需的结构，例如几个文件、谁先提交、改了第几行。
- MUST：指代工作单位的字眼本身也不要写，统一用「用户机器」「用户的项目」。
- 允许保留：通用技术名词与标准目录（Unity、Lua、SVN、TortoiseSVN、`Assets/`、`Editor/`、`.prefab`）、泛指的角色（「同事」）与资源类别（「美术文件」），以及不带标识的规模数字（文件数、耗时）。
- MUST：发现历史提交里已经有这类内容时，只在当前分支上替换，并如实报告。重写 git 历史属于破坏性操作，需要用户单独授权。

## 12. `@path` 引用解析

- MUST：`AGENTS.md` 是唯一入口文件。
- MUST：`@path` 按仓库根目录解析，不按当前工作目录漂移。
- MUST：按出现顺序加载引用文件，并自动去重。
- MUST：支持递归解析和循环保护。
- MUST：禁止引用仓库外文件或敏感文件。
- SHOULD：只在涉及任务时报告已加载和未加载的引用文件；不要在无关闲聊中制造噪音。
- MUST：引用文件缺失时，说明具体路径和原因，但不中断其他可用规则加载。

## 13. Review rubric

> MUST：PR 合并前的 review 必须由**独立于实现者的人或 agent** 完成（见 §4.1 独立 review 门槛）；实现者的自查不满足该门槛。

Review 时优先检查：

1. failure path 是否正确
2. cleanup / rollback 是否缺失（尤其是 git 操作中途失败后仓库停在什么状态）
3. 空输入、`null`、`undefined`、空 pathspec、空参数列表是否安全——本项目已因空 pathspec 造成过误伤
4. 破坏性 git 操作是否有确认流程、是否可撤销、是否会丢用户数据
5. 并发刷新、文件监听重入、重复 invoke 是否安全
6. 跨文件隐藏耦合是否增加（尤其是组件绕过 store 直接 `invoke`）
7. Tauri 命令签名改动是否前后端同步（`snake_case` ↔ `camelCase`，§7.3）
8. 是否缺少回归测试；测试是否真的建了 fixture 仓库而不是依赖现有仓库
9. 测试的**输入是否真是实际场景的形态**：名为「覆盖 X」的测试若测的不是 X 的真实形态，属虚假信心，阻断
10. 是否引入 ghost dependency
11. 跨平台路径行为（Windows 反斜杠、盘符、大小写）是否被覆盖
12. 若本 PR 执行 `docs/superpowers/plans/` 下的计划，是否附带 `<计划文件名>-decisions.md`（§2.1）。**先读该文件的「偏离计划」条目再看 diff** —— 与计划不一致但未记录的改动，视为未经说明的偏离，阻断
13. diff、commit message 和 PR 正文里，是否出现了与用户工作单位相关联的内容，包括近似改写（§11.1）。出现即阻断
14. 有可见变化的改动，PR 的 Test plan 里是否写明用户已真实验收（§5.4）。没有则可以 review，但不得合并
