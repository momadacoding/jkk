# 冲突收尾：二进制冲突取一边 + Continue / Abort — 决策日志

对应第 51 号 issue（范围按 2026-10-17 的评论调整：逐文件取一边只给二进制冲突）。没有单独的计划文件，issue 正文
与评论就是计划。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| T1 核对 issue 现状 | 完成 | 本文件 | 读代码，见 T1 节 |
| T2 Rust：取一边、Continue、Abort + fixture 测试 | 完成 | `engine/operation.rs`（新）、`engine/conflicts.rs` 的 `resolve_take_side`、`commands/conflict.rs` 三条命令、`tests/conflict_finish.rs`（32 条） | `conflict_finish` 32 条全过；去掉 `GIT_EDITOR=true` 的变异让 3 条变红 |
| T3 前端纯逻辑 + vitest | 完成 | `engine/conflicts.ts` 的 `operationControls`、`engine/conflictView.ts` 的 `sideLabels` / `describeTakeSide` | 先红后绿：新增 22 条先失败，实现后 69 条全过 |
| T4 UI 接线 | 完成 | `RepoStateBanner`、`ConflictNotice`、`LocalChangesView`（按钮 + 右键菜单）、`RepoTab`、`styles.css` | `pnpm build`、`pnpm test`（2151 条）全过 |
| T5 tauri dev 实测 | 完成 | 见 T5 节 | 两个 fixture 仓库走完 merge 与 rebase 全流程 |
| T6 独立 review 与修复 | 完成 | 见 T6 节：4 条重要、5 条小问题全部修掉 | `conflict_finish` 37 条、lib 220 条、vitest 2153 条全过；tauri dev 第二轮实测 |

## T2

### 偏离计划

- issue 只说 Continue「仍有未解决冲突时禁用」。后端另加两道核对：前端传来 `expected`（界面看到的 `repo_state`），
  与执行时不一致就报 `operation_changed`，不猜用户想收尾的是哪个操作；`no_operation` 同理。
- Continue 的返回值是 `{ kind: 'done' } | { kind: 'stopped', conflicts }`，issue 没写。rebase / 一次处理多个提交时，
  Continue 接着处理下一个又撞上冲突是正常流程，git 却以非 0 退出；不区分的话界面会把 git 的英文原文当错误弹出来。

### 计划没写的坑

- **开发机 shell 自带 `GIT_EDITOR=true`**（Claude Code 设的）。它盖过 fixture 里的 `core.editor false`，第一版测试在
  去掉 `GIT_EDITOR=true` 的变异下照样全绿。测试进程现在先清掉 `GIT_EDITOR` / `VISUAL` / `EDITOR` /
  `GIT_SEQUENCE_EDITOR`，变异后 merge、rebase 的 Continue 3 条变红。
- 实测：cherry-pick / revert 的 `--continue` 不起编辑器（变异下也不红），merge 与 rebase 会起。仍统一带上。
- 实测：rebase 的冲突解成与上游完全相同，`rebase --continue` 退出 0，那一笔被丢掉，分支落在上游上。
- 实测：单个 cherry-pick 的冲突解成与 HEAD 相同，`cherry-pick --continue` 拒绝（`The previous cherry-pick is now empty`），
  状态不变。空提交走提交框的「提交 cherry-pick」（后端带 `--allow-empty`，第 74 条）。没有为此加 Skip 按钮。

### 为什么这么改是安全的

- 取一边：路径为空 / 越界拒绝；`--literal-pathspecs` + `--`；执行前重读 index，只接受仍是 UU / AA 且不是结构冲突的
  路径。测试覆盖 `f[1].bin` 不误伤 `f1.bin`、中文 / 空格 / 以 `-` 开头的路径、已在外面解决、DU、同步锁。
- Continue / Abort 没有 pathspec。子命令按 libgit2 的原始状态选（`ApplyMailbox` → `am`），前端字符串只作核对。
- Abort 在前端一律二次确认、默认焦点在取消。测试核对 merge / rebase / cherry-pick（单个与一次多个）/ revert 放弃之后
  HEAD、分支、`status --porcelain`、文件内容都回到操作之前；linked worktree 里同样成立，主工作区不受影响。
- SVN：同步锁在时拒绝；journal 文件在时拒绝（`svn_sync_unfinished`），前端同时用 `svnSyncBlockedReason` 置灰。

## T3 / T4

### 偏离计划

- 取一边除了右键菜单，也放进了冲突说明里的按钮（和 ③ 的保留 / 删除同一处）。只在右键菜单里的话，选中二进制冲突
  文件时右侧只说「二进制文件冲突」、唯一的按钮是 Stage，用户找不到出口。
- 取一边前的确认：只在工作区与 HEAD 不同时弹（`describeTakeSide`）。相同时被覆盖的内容就在 HEAD 里，不会丢；
  不同多半是手动换过的文件，覆盖了找不回来。issue 没写这一条。
- 「用哪一边」的名字按 `repo_state` 起：rebase 里 ours 叫「用上游（HEAD）的版本」，theirs 叫「用正在重放的提交的
  版本」；没有进行中的操作（stash 撞出的冲突）只说「另一边」。
- merge 时横幅的「继续合并」与提交框的「提交合并」并存：前者用 git 生成的说明（`merge --continue`），后者用用户
  写的说明。按钮 title 写明了这一点。
- rebase 与一次处理多个提交的 Continue 先过 `guardMerge`（merge driver 检查）：它会接着合并后面的提交。

## T5

`pnpm tauri dev --config`（identifier `com.momadacoding.jkk.e2e51`），启动时去掉了 `GIT_EDITOR` 环境变量，确认
`app.exe` 来自本 worktree 的 `src-tauri\target\debug\`。fixture 仓库建在 worktree 的 `src-tauri/target/e2e51/`
（gitignored），用 Playwright 经 CDP 驱动真实窗口：

| 场景 | 结果 |
|---|---|
| merge 停在 a.txt（文本）+ img.bin（二进制）冲突 | 横幅显示「继续合并」（置灰，title 说明 2 个冲突）、「放弃合并」 |
| 选中 img.bin | 冲突说明给出「用 HEAD 这边的版本」「用合并进来的版本」「Stage」；右键菜单同样有这两项 |
| 点「用合并进来的版本」 | 工作区与 HEAD 相同，不弹确认；img.bin 变成 feat 版本并暂存，横幅变成 1 个冲突。`invoke` 的 `side` 参数实测通 |
| 外部解决 a.txt 后点「继续合并」 | 生成 `Merge branch 'feat'` 合并提交，`MERGE_HEAD` 消失，横幅消失 |
| rebase 两个提交各自冲突，解决第一个后点「继续 rebase」 | 第一个重放完、停在第二个冲突上，没有错误横幅，横幅显示 1 个冲突 |
| 点「放弃 rebase」 | 确认框说明后果，默认焦点在 Cancel；确认后 feat 回到 rebase 前的 OID，工作区干净 |

## T1

### 偏离计划

- issue 正文写「逐文件解决（冲突文件右键菜单）」覆盖所有冲突。按 2026-10-17 评论缩到**二进制内容冲突**（④c，
  外部 merge 工具合不了的那种）。其余情况已有出口：①②④a④b 交给外部 merge 工具，③（DU / UD）已有
  `resolve_delete_modify` 的保留 / 删除，⑤ 结构冲突仍指向命令行。
- issue 风险里「DU / UD 需单独处理」：第 50 条已经做了（`resolve_delete_modify`），本条不再重复。取一边的后端
  只接受 UU / AA 且三个 stage 都是普通文件的冲突，其余报「状态已变化」。

### 计划没写的坑

- SVN 混合仓库的更新 / 交付流程会自己停在 `git rebase` 冲突上（journal phase = `rebase`），横幅里有它自己的
  「继续 / 放弃」。通用的 `rebase --continue` / `--abort` 不能抢它的：流程收尾要核对 journal、放回 WIP。
  后端在 `.git/mygitclient-sync.json` 存在时拒绝，前端用 `svnSyncBlockedReason` 把两个按钮置灰并说明原因。
- `repo_state` 把 libgit2 的 `ApplyMailbox`（`git am` 停下）也报成 `rebase`。收尾命令必须按 libgit2 的原始
  状态选：`am --continue / --abort`，不能一律 `rebase --continue`。

## T6

`/code-review high`（独立 agent，只读 diff）给出 9 条，全部处理：

| 条目 | 问题 | 处理 |
|---|---|---|
| 重要 1 | 双击「继续」：`finishingRef` 在 `guardMerge` 的 IPC 之后才占，第二下钻过去跑两次 `--continue` | 占位挪到所有 await 之前，`finally` 里释放。实测双击只出一个合并提交 |
| 重要 2 | ④c 的路径在工作区里被换成目录时，`checkout --ours/--theirs` 会连同里面未跟踪的文件一起删掉 | 后端先用 `workdir_file` 核对：只接受普通文件或不存在，否则 `take_side_not_regular`。确认过覆盖也拒绝（确认框说的是覆盖文件，不是删目录） |
| 重要 3 | 是否确认只看前端缓存的 `sameAsHead`，用户刚换完文件、监听还没刷新就点下去会静默覆盖 | 后端自己比工作区与 HEAD，不同且没带 `overwrite` 时报 `take_side_overwrite`；前端收到后补问同一个确认框，确认后带 `overwrite: true` 重来。实测：写文件后立刻点，弹出确认，取消后文件未动 |
| 重要 4 | 交互式 rebase 后面有 `reword` / `squash` 时，`GIT_EDITOR=true` 让它们悄悄不编辑 | Continue 前读 `rebase-merge/done` 最后一步与 `git-rebase-todo`，有会起编辑器的步骤（reword、squash、`fixup -c`、`merge -c`）就拒绝（`rebase_needs_editor`），交给命令行 |
| 小 5 | `git am` 停下被报成 `rebase`，按钮与确认框说错命令 | `repo_state` 对 `ApplyMailbox` 单独报 `am`，前端给 am 自己的文案。`ApplyMailboxOrRebase` 仍报 `rebase` |
| 小 6 | rebase 时工作区有没暂存的改动、单个 cherry-pick 解成空，git 只给英文 | 后端在原文前补中文说明，原文保留。**实测**：没暂存改动时 git（2.51，merge 后端）报的是「You must edit all merge conflicts…」，而且写在 **stdout** 上、stderr 为空——原来只收 stderr，界面上会是一条空白错误。Continue 改成两路都收 |
| 小 7 | 取一边 `checkout` 成功、`add` 失败时列表不刷新 | 前端不再走 `runAndRefresh`，成败都刷新 |
| 小 8 | `continue_and_abort_refuse_while_sync_lock_held` 只测了 Abort | 补上 Continue（先解决冲突，免得被「还有冲突」挡在锁前面） |
| 小 9 | 测试的 doc comment 挪错位置 | 放回 `cherry_pick_sequence_continue_picks_the_rest` |

### 计划没写的坑

- `repo_state` 新增取值 `am`。前端只有 `operationControls` / `repoStateBanner` 读它的具体值，`am` 不在 `FINISHED_BY_COMMIT` 里，
  提交框照旧叫 Commit。
- 取一边时工作区文件不存在（被删了）不需要确认：没有东西会被覆盖。
