# 重放合并改用一个 `git merge-tree --stdin` 进程 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 一次 `replay_onto` 只起一个 `git merge-tree --write-tree -z --stdin` 进程，逐行喂入每个提交的合并；`commit-tree` 照旧逐个起。

**Architecture:** `git_cli.rs` 新增一个逐行交互的 git 进程封装 `GitLineSession`（经 `git_command` 起进程）。`svn_replay.rs` 在 `replay_onto` 里按需建一个 `MergeSession`，`merge()` 先走会话，会话出任何问题就退回现在的单次调用。两个调用方（交付、跟进）不改。

**Tech Stack:** Rust（`std::process`）、git CLI ≥ 2.49 的 `merge-tree --stdin`（更老的 git 走单次调用）、cargo test + fixture 仓库。

**Spec:** 本计划自带设计（第 1 节）。来源是 2026-11-30 的方案报告（在对话里，没有入库），以及同日对照代码与实测的核实结论。报告里要改的 3 处已经改进本文：git 版本的理由、`require_oid`、perf 记录的含义。

## 1. 设计

### 1.1 为什么

跟进的重放阶段每个提交起 2 个进程：merge-tree、commit-tree，各约 126 ms。在这台装机上，光起一个 git 进程就要 60–70 ms。25 个本地提交时，merge-tree 合计 3143 ms（2026-11-30 19:56 的 perf 日志，由报告给出，本机没有这份日志）。合并放进一个进程以后，预计每次跟进省 2–3 s，以 Task 6 的装机实测为准。

### 1.2 协议（2026-11-30 用 git 2.51.2 在 fixture 里实测，报告用 2.55 实测过）

```text
启动：git merge-tree --write-tree -z --stdin
每个提交写一行：<C^> -- <cur> <theirs>\n        （--merge-base 不能和 --stdin 一起用，只能用 `--` 形式）
每条记录 = <status>\0 + 单次调用的完整输出 + \0
  status "1"（干净）：<tree>\0 之后紧跟一个空字段
  status "0"（冲突）：<tree>\0 之后是 stage 行、空字段、说明文字（与单次调用逐字节相同）
有冲突时进程退出码仍是 0，只能看 status 字段
坏的一行：前面的记录照常输出，进程退出 128，stderr 写原因
```

- 每写一行就能读到这一行的结果，不用等 stdin 关闭。**只对 git ≥ 2.49.0 成立**：更早的版本不 flush，见 Global Constraints。
- 会话能读到别的进程刚建的提交：每行之后另起 commit-tree，下一行引用它，结果正常。
- merge / diff3 / zdiff3 三种 `merge.conflictStyle` 下，单次调用与 `--stdin` 的输出逐字节相同。覆盖了内容冲突、改/删冲突、中文路径和干净合并。

### 1.3 不变量

1. 交给下游的树、冲突文件、stage 条目、冲突标记内容、说明文字，都与现在逐字节相同。
2. 只写对象，不写 ref、索引和磁盘。`replay_onto` 返回时（含任何 `?` 提前返回）不留子进程。
3. 会话出任何问题，这个提交就改走现在的单次 `merge()`，报错与改动前相同：129 报 `too_old`，其余报 `failed`。

### 1.4 状态机（`MergeSession::merge`）

```text
force_single 注入 / 已标记 broken / 三个 OID 任一不过 require_oid  → 单次 merge()
没有会话 → spawn；spawn 失败 → broken，warn，单次 merge()
写一行，读 status、tree
  "1" + 下一个字段为空         → Clean(tree)，会话继续
  "0"                          → 收尾（关 stdin、读到 EOF、wait）
                                 退出码 0：body = tree + "\0" + 剩余输出去掉末尾一个 "\0"
                                           → 现有 conflict_files / conflict_stages 解析，会话置空（不是 broken）
                                 退出码非 0：broken，warn，单次 merge()
  其他（EOF、读写出错、status 不是 0/1、tree 不是 40 位十六进制、clean 后字段不为空）
                               → 丢弃会话，broken，warn，单次 merge()
```

- broken 之后，本次 `replay_onto` 余下的提交都走单次调用。冲突后会话置空：下一个提交如果还要合并（「用磁盘内容继续」），就按需再起一个会话。
- 全部提交都命中 memo 时，一个会话都不起。

## Global Constraints

- 不新增依赖（npm、crate 都不加）。
- git 下限不变：全局 2.36（`git_cli.rs:39`），交付慢路径 2.40（`git_cli.rs:26`），跟进 2.43（`svn_follow.rs:131`）。`--stdin` 和 `[<base> -- ]` 行格式从 git 2.40.0 的文档起就有（git-scm.com/docs/git-merge-tree/2.40.0，2026-11-30 查），**但 2.49.0 之前每条记录不 flush，管道上会死锁**（2026-12-01 独立 review 发现并核实，见 decisions 的 T5 节）。所以会话只在 git ≥ 2.49.0 时启用（`git_cli::MERGE_TREE_STDIN_FLUSHES`）；更老的 git 根本不起会话，直接走单次调用，行为与改动前完全相同。
- 子进程一律经 `git_command` 起（`GIT_TERMINAL_PROMPT=0`、`hidden_command`、直接起 git.exe）。不在调用点自己 `Command::new`。
- 错误一律映射为 `GitError`，码沿用调用方的 `ReplayCodes`。
- 注释用中文，写「为什么」。`cargo clippy --all-targets` 零告警，不加 `#[allow]`。
- 改动只落在 `src-tauri/src/engine/git_cli.rs`、`src-tauri/src/engine/svn_replay.rs`、`src-tauri/tests/` 和本计划的 decisions 文件。`svn_deliver.rs`、`svn_follow.rs` 不改。

## Review Focus

1. **经 `cmd\git.exe` 启动器起的 git（没走直接起 git.exe 那条路）：** kill 只能杀掉启动器，真正的 git.exe 会变成孤儿。所以 `Drop` 不 kill，只靠关 stdin 让 git 自己退出（Task 1 的 `drop_closes_stdin_and_reaps_without_kill`）。
2. **一条冲突记录超过管道缓冲（几百个冲突文件，说明文字 >64 KB）：** 不能死锁，结果要与单次调用相同（Task 3 的 `many_conflicts_large_record`）。
3. **会话中途 git 被杀掉（杀毒软件、用户结束进程）：** 这个提交和之后的提交退回单次调用，结果不变，不报错（Task 3 的 `break_session_after`）。
4. **第一行就失败（git 2.36–2.39 不认识 `--stdin` 的交付慢路径）：** 退回单次调用，错误码与现在相同（Task 3 的 `break_session_after(0)`）。
5. **整条分支都命中 memo（`plan_others` 共享提交）：** 不起会话（Task 4 Step 2 第二段：要数 perf 日志里的 proc 记录，只能放在预算测试那个单测试二进制里）。

---

### Task 0: 建 worktree，落库计划与决策日志

**Files:**
- Create: `docs/superpowers/plans/2026-11-30-replay-merge-tree-stdin-decisions.md`
- Move in: 本计划文件（主工作区里写好、还没提交的话，带进 worktree 分支，随 PR 一起合）

- [ ] **Step 1:** 用 `EnterWorktree` 建 worktree 并切入。跑 `git log --oneline -3`，基点应是最新的 `master`。
- [ ] **Step 2:** 建 decisions 文件，含进度总账表（Task 0–6）和 AGENTS.md §2.1 要求的四类条目。先写进 Task 0 节的「偏离计划」：
  - 交互式会话不走 `run_git*`（AGENTS.md §7.3），因为一次性封装做不了逐行交互。会话放在 `git_cli.rs`、复用 `git_command`。
  - 报告写的是「Drop 里必要时 kill」，本计划改成不 kill（Review Focus 第 1 条）。
  - 报告写的是「`require_oid` 已保证」，实际 `replay_onto` 内不校验，本计划改成每行写入前校验。
- [ ] **Step 3:** `git status --short`，应只看到这两份文档。提交：`docs(svn): 重放合并改用 merge-tree --stdin 的计划与决策日志`。

### Task 1: `GitLineSession`

**Files:**
- Modify: `src-tauri/src/engine/git_cli.rs`（新类型放在 `pipe_through` 之后；单元测试放进现有 `mod tests`）

**Interfaces:**
- Produces:
  ```rust
  pub struct GitLineSession { /* child, stdin: Option<ChildStdin>, stdout: BufReader<ChildStdout>,
                                 stderr 读空线程的 JoinHandle<Vec<u8>>, timer: Option<perf::ProcTimer> */ }
  pub struct SessionEnd { pub code: i32, pub rest: Vec<u8>, pub stderr: String }
  impl GitLineSession {
      pub fn spawn(path: &str, args: &[&str]) -> Result<Self>;
      /// 写 `line` + "\n"，写完即 flush。
      pub fn write_line(&mut self, line: &str) -> Result<()>;
      /// 读到下一个 NUL 为止（不含 NUL）。EOF 且一个字节都没读到给 Ok(None)；读了一半遇到 EOF 是 Err。
      pub fn read_field(&mut self) -> Result<Option<Vec<u8>>>;
      /// 关 stdin，把 stdout 剩余读到 EOF，wait，收 stderr 线程，结账 timer。
      pub fn finish(self) -> Result<SessionEnd>;
      #[doc(hidden)] pub fn kill_for_test(&mut self);
  }
  impl Drop for GitLineSession  // 还没 finish 时：关 stdin → stdout 读到 EOF → wait → 结账 timer。不 kill。
  ```

- [ ] **Step 1: 写失败的单元测试**（fixture 用 `tempfile::TempDir` + `git init`，造 base / ours / theirs 三个提交）
  - `line_session_clean_merge_record`：写一行干净合并。连读三个字段，依次是 `"1"`、40 位 tree、空；再 `finish()`，`code == 0`、`rest` 为空。
  - `line_session_conflict_then_finish`：写一行冲突合并。读到 `"0"` 和 tree 后 `finish()`。`tree + "\0" + rest` 去掉末尾一个 `"\0"` 后，等于 `run_git_code_bytes` 单次调用的 stdout。
  - `line_session_bad_line_then_eof`：先写一行干净的，再写 `deadbeef -- <a> <b>`。第一条记录完整。之后 `read_field()` 返回 `Ok(None)` 或 `Err`，不能挂住。`finish()` 的 `code == 128`，`stderr` 含 `could not parse`。
  - `drop_closes_stdin_and_reaps_without_kill`：spawn 后写一行，读完记录，然后直接 drop。drop 必须在 5 s 内返回（另起线程跑，`recv_timeout` 断言）。
- [ ] **Step 2:** `cargo test --lib git_cli`，预期因 `GitLineSession` 不存在而编译失败。
- [ ] **Step 3: 实现。**
  - `spawn` 经 `git_command(path)?`，三个管道都设成 piped。`ProcTimer::start(&cmd)` 从 spawn 计到 wait，写法照抄 `pipe_through`，spawn 失败也要结账。
  - stderr 由单独线程 `read_to_end`。
  - `read_field` 用 `BufRead::read_until(b'\0')`。
- [ ] **Step 4:** `cargo test --lib git_cli`，全过。
- [ ] **Step 5:** 提交 `feat(engine): 逐行交互的 git 进程封装 GitLineSession`。

### Task 2: `replay_onto` 接会话，加退回与注入点

**Files:**
- Modify: `src-tauri/src/engine/svn_replay.rs`（`merge()` 附近，第 609–654 行；`replay_onto` 第 196–324 行只改第 258 行的调用）

**Interfaces:**
- Consumes: Task 1 的 `GitLineSession`、`SessionEnd`。
- Produces:
  ```rust
  struct MergeSession { inner: Option<GitLineSession>, broken: bool }
  impl MergeSession {
      fn new() -> Self;
      fn merge(&mut self, repo: &str, cur: &str, parent: &str, theirs: &str,
               c: &ReplayCommit, codes: &ReplayCodes) -> Result<Merged>;
  }
  /// 单次调用退出码 1 的那一支抽出来，会话的冲突分支共用：入参是从 tree 开始的完整输出。
  fn conflict_from(out: &str) -> Merged;

  #[doc(hidden)]
  pub mod fault {            // 仿 svn_follow::fault：thread-local + 守卫，守卫 drop 即撤销
      #[must_use] pub struct Armed;
      /// 本线程上全部走单次调用（对照测试用）。
      pub fn force_single() -> Armed;
      /// 本线程上每个会话写完第 n 行、读完它的记录之后 kill_for_test；n == 0 是起完进程就 kill。
      pub fn break_session_after(n: usize) -> Armed;
  }
  ```

- [ ] **Step 1: 实现。**
  - `replay_onto` 开头 `let mut ms = MergeSession::new();`，第 258 行改成 `ms.merge(...)`，其余不动。
  - `MergeSession::merge` 按 1.4 节的状态机走，每次调用包一层 `perf::inproc("replay merge", ...)`。
  - 退回时 `log::warn!`，写清是哪个提交、哪一步出的错。
  - 字节转字符串用 `String::from_utf8_lossy`，与 `run_git_code` 一致。NUL 是 ASCII，按 NUL 切开再分别转，不会切坏多字节字符。
- [ ] **Step 2: 跑现有测试，全过（不加新测试，只证明行为没变）。**
  `cargo test --test svn_replay --test replay_inproc_identity --test git_read_replay --test svn_follow_replay_budget`。
  然后跑 `svn_follow*`、`svn_deliver*` 相关的测试二进制。按 memory 的规矩逐个二进制前台跑，每批少于 10 分钟。
  预期：`svn_follow_replay_budget` 失败在 `>= COMMITS`（merge-tree 只剩 1 个），这条留给 Task 4。其余全过。
- [ ] **Step 3:** 提交 `perf(svn): 重放的合并共用一个 merge-tree --stdin 进程`。

### Task 3: 对照测试 `tests/replay_merge_session.rs`

**Files:**
- Create: `src-tauri/tests/replay_merge_session.rs`（fixture 与造提交的写法照 `tests/replay_inproc_identity.rs`：`commit-tree -F`、钉住作者日期；每个测试开头设同样的 `GIT_COMMITTER_NAME/EMAIL/DATE`，值固定，并发设置也不会互相干扰）

**Interfaces:**
- Consumes: `svn_replay::{replay_onto, commits_between, ReplayOpts, ReplayOutcome, …}`、Task 2 的 `svn_replay::fault`。

每个场景跑同一个辅助函数 `fn both(fx, opts) -> (ReplayOutcome, ReplayOutcome)`。它跑两遍：一遍不加注入（走会话），一遍在 `fault::force_single()` 下（走单次调用），断言两个 `ReplayOutcome` 完全相等（`==`，覆盖 map、dropped、rewritten、resolved，以及冲突时的 at、files、tree、stages）。

- [ ] **Step 1: 写测试**，每个场景一个 `#[test]`：
  - `clean_chain_25`：25 个提交的干净链。
  - `content_conflict_midway`：第 10 个提交内容冲突，断言 `at` 是第 10 个。
  - `modify_delete_conflict`
  - `rename`
  - `chinese_paths`
  - `binary_file`
  - `became_empty_dropped` 和 `originally_empty_kept`（`drop_empty: true`）
  - `superseded_c_prime`：给出 P，走 C′。
  - `resolved_continue_after_conflict`：`resolved` 给出冲突文件的 blob，冲突后继续，结果是 `Done`。
  - `shared_memo_two_branches`
  - `conflict_style_zdiff3`：仓库配置 `merge.conflictStyle=zdiff3` 下冲突。
  - `many_conflicts_large_record`：300 个文件都冲突（Review Focus 第 2 条）。
  - `break_session_after`：n 取 0、1、5，各跑一遍 `clean_chain_25` 和 `content_conflict_midway`，结果与 `force_single()` 相同（Review Focus 第 3、4 条）。
- [ ] **Step 2:** `cargo test --test replay_merge_session`，全过。
- [ ] **Step 3: 变异检查。** 临时把 1.4 节「去掉末尾一个 `\0`」改成不去，`conflict_style_zdiff3` 或 `content_conflict_midway` 必须变红。确认后改回，结果记进 decisions。
- [ ] **Step 4:** 提交 `test(svn): 会话与单次调用的重放结果对照`。

### Task 4: 进程预算测试改成「恰好 1 个会话」，并检查不留进程

**Files:**
- Modify: `src-tauri/tests/svn_follow_replay_budget.rs:77-84`

- [ ] **Step 1: 改断言。**
  - `git merge-tree` 的 proc 记录恰好 1 条。fixture 只有一条分支、不冲突，所以只有一次 `replay_onto`。
  - `git commit-tree` 仍然 `>= COMMITS`。
  - 改第 77 行的注释。白名单循环不动。
  - 注释写明：proc 记录要等 wait 之后才写，所以 `follow` 返回时记录已经在，就证明会话已经收掉了。
- [ ] **Step 2: 在同一个测试函数里顺序追加两段**（共用一个 perf 日志，按 `since` 行号分段计数，不另开 `#[test]`，免得并发打乱计数）：
  - `fault::break_session_after(3)` 下再跟进一次（先让 SVN 再前进一个版本）。`git merge-tree` 记录应为 1 + (COMMITS − 3)，结果与没有注入时一样是 `Done`。
  - 同一份 memo 对同一段提交直接调第二次 `replay_onto`（全部命中 memo），`git merge-tree` 记录为 0（Review Focus 第 5 条）。
- [ ] **Step 3:** `cargo test --test svn_follow_replay_budget -- --nocapture`，全过，并把打印出的进程表抄进 decisions。
- [ ] **Step 4:** 提交 `test(svn): 跟进的重放只起一个 merge-tree 进程`。

### Task 5: 全量验证、独立 review、Draft PR

- [ ] **Step 1:** 在 `src-tauri/` 下依次跑 `cargo fmt --check` → `cargo clippy --all-targets` → `cargo test`。`cargo test` 按测试二进制分批前台跑（memory：全量跑会被回收）。
- [ ] **Step 2:** 独立 review（`/code-review` 或独立 subagent，按 AGENTS.md §13）。reviewer 先读 decisions 的「偏离计划」，重点看 Review Focus 五条。高危问题修完再往下走。
- [ ] **Step 3:** 更新 decisions 总账，push，`gh pr create --draft`。正文写测试计划，并标明 Task 6 待装机。

### Task 6: 装机实测（合并、发版之后）

- [ ] **Step 1:** 在 Client 仓库等一次自动跟进，跑 `node scripts/perf-summary.mjs <perf.jsonl> --around svn_follow_auto`。
- [ ] **Step 2: 判定。**
  - 每次重放只有 1 条 `proc git merge-tree`。
  - 同等提交数下，重放窗口（第一条 `inproc replay merge` 开始，到最后一条 `proc git commit-tree` 结束）比 2026-11-30 19:56 的 7.8 s 少 2 s 以上。
  - **不要**拿那条 proc 记录的 `dur` 或 summary 里它的 total 去和旧的 3143 ms 比：它是整段重放的墙钟时间，把 commit-tree 都包在里面。合并本身的耗时看 `inproc replay merge` 的 total。
- [ ] **Step 3:** 结论写进 decisions。没达到 2 s 的话，记下每行合并的 p50/p95，作为是否做 commit-tree 批量化（报告里的方案 1）的依据。

## 未决（不阻塞实现）

- `plan_others` 每条其他分支各开一个会话，每条多一个进程。实测有必要再考虑共用。
- 会话卡住（git 不退出）没有超时，与现在的单次调用一致，本计划不加。
- 真实仓库（约 2.6 万文件）里会话内一次合并要多久，现在不知道，以 Task 6 为准。
