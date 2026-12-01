# 重放合并改用一个 `git merge-tree --stdin` 进程 — 决策日志

对应计划 `2026-11-30-replay-merge-tree-stdin.md`。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| T0 worktree、计划与本文件 | 完成 | 本文件、计划 | `git log --oneline -3` 基点 3446ac0 |
| T1 `GitLineSession` | 完成 | `engine/git_cli.rs` 的 `GitLineSession` / `SessionEnd` | 先红后绿：4 条单元测试；`cargo test --lib git_cli` 17 条全过 |
| T2 `replay_onto` 接会话 | 完成 | `engine/svn_replay.rs` 的 `MergeSession`、`conflict_from`、`fault` | `svn_replay` 19、`replay_inproc_identity` 1、`git_read_replay` 8 与 20 个跟进/交付二进制全过 |
| T3 对照测试 | 完成 | `tests/replay_merge_session.rs` | 13 条全过；对调 cur/theirs 的变异 3 条变红 |
| T4 进程预算测试 | 完成 | `tests/svn_follow_replay_budget.rs` | 1 条通过，进程表见 T4 节 |
| T5 全量验证、review、Draft PR | 完成 | review 修复见 T5 节；Draft PR | `cargo fmt --check`、`cargo clippy --all-targets` 零告警；全量 101 个测试二进制逐个跑：2107 条过、1 条失败（`no_console_window`，已修）；修复后 lib 231 条与重放/交付/跟进相关二进制复跑全过 |
| T6 装机实测 | 待发版 | | |

## T0

### 偏离计划

无。以下三条是计划相对**原报告**的偏离，按计划要求记在这里，review 时逐条核对：

- 交互式会话不走 `run_git*`（AGENTS.md §7.3）：一次性的封装做不了逐行交互。会话放在 `git_cli.rs`、复用 `git_command`，
  不在调用点自己起进程。
- 报告写「Drop 里必要时 kill」，本计划改成不 kill：经 `cmd\git.exe` 启动器起的 git，kill 只杀得掉启动器，真正的
  git.exe 会留成孤儿。关 stdin 后 `merge-tree --stdin` 自己退出，卡住时与现在的单次调用一样没有超时。
- 报告写「`require_oid` 已保证一行里只有 OID」。实际 `replay_onto` 内不校验：`onto` 由调用方间接查过
  （交付 `commits_between(base)`、跟进 `all_committed(new)`），其余来自 git 的输出。本计划改成每行写入前校验三个 OID。

### 计划没写的坑

- 计划写好时放在主工作区（未提交），开 worktree 后拷进来随分支提交。主工作区那份未跟踪的副本要等用户删掉，否则合并后
  `git pull` 会因为未跟踪文件挡路而拒绝。

### 为什么这么改是安全的

T0 只有文档。

## T1

### 偏离计划

- 计划写单元测试「放进现有 `mod tests`」，实际另开了 `mod line_session_tests`（文件末尾）：要一套自己的 fixture
  （临时仓库、造提交），和版本号解析那些测试混在一起不好读。只影响测试的组织。

### 计划没写的坑

- `finish(self)` 之后 `Drop` 还会再跑一遍：用 `reaped` 标记只收尾一次，第二次 `wait()` 拿的是 std 缓存的退出状态。
- `kill_for_test` 也走 `reap`（关 stdin、读空、wait），之后 `write_line` 稳定报「stdin 已经关闭」，注入的失败点因此
  是确定的，不靠管道断开的时机。

### 为什么这么改是安全的

- 不 kill 也收得掉：`drop_closes_stdin_and_reaps_without_kill` 在 git 正等下一行时 drop，5 s 内返回。
- stderr 单独线程读空，stdout 在收尾时读到 EOF 才 wait：git 卡在写大记录上的情形不会死锁。

## T2

### 偏离计划

- `merge()` 里退出码 1 那一支抽成 `conflict_from`，会话的冲突分支共用，计划里就是这样写的。
- `MergeSession` 比计划的 `{ inner, broken }` 多一个 `lines` 字段：当前会话答完的行数，只给
  `fault::break_session_after` 判断什么时候断掉用。

### 计划没写的坑

- 现有测试二进制按字母序跑，`svn_follow_replay_budget` 一失败 cargo 就不跑后面的 `svn_replay`，要单独再跑。
- 预算测试失败的形态正是计划预期的：`git merge-tree` 1 次、`git commit-tree` 12 次（10 个提交 + 2 次别的用途）。

### 为什么这么改是安全的

- 会话路径之外的行为一字未改：`broken`、OID 不完整、`force_single` 三种情况都直接调原来的 `merge()`。
- 会话出任何问题都在 `via_session` 里变成 `Err(String)`，不会变成调用方看到的 `GitError`；调用方看到的错误只可能来自
  退回后的单次调用，与改动前相同。
- 跟进、交付相关的 20 个测试二进制（`svn_deliver`、`svn_follow*`、`svn_local_only_edit`、`svn_sync_out*`）在改动后全过。

## T3

### 偏离计划

- `became_empty_dropped` 与 `originally_empty_kept` 合成一条 `became_empty_dropped_and_originally_empty_kept`：
  同一条链上一个变空、一个原本就空，一次重放同时断言 `dropped` 只有前者。
- `break_session_after` 用 12 个提交的链（不冲突，或在第 10 个冲突），不是计划写的 `clean_chain_25` 与
  `content_conflict_midway`：3 个 n × 2 种链要建 6 个 fixture，25 个提交太慢；n 取 0、1、5 都落在 12 之内，
  冲突在断掉之后，覆盖的路径相同。

### 计划的错误

- 计划 Step 3 的变异「不去掉记录结尾那个 `\0`」测不出来：多出的 NUL 落在说明文字之后，`conflict_files` /
  `conflict_stages` 读到第一个空字段就停，树取第一个字段，`ReplayOutcome` 里不含说明文字。改用「会话行里对调
  `cur` 与 `theirs`」：stage 2/3 与冲突标记都换边，`content_conflict_midway`、`conflict_style_zdiff3`、`chinese_paths`
  3 条变红，改回后全绿。这同时证明对照测试真的走了会话（会话若一直静默退回单次调用，变异不会有任何效果）。

### 计划没写的坑

- 对照测试的 fixture 第一版每个文件起 2 个进程，300 个文件的场景单测就要 2 分钟以上、整个二进制 357 s。改成同样的
  内容只 hash 一次、索引一次 `--index-info` 写完，降到 183 s。
- 闭包的返回类型里带引用时生命周期不能省略（`Vec<Edit>` 编不过），`edits` 改成内部函数。

### 为什么这么改是安全的

- 13 个场景都比较整个 `ReplayOutcome`，覆盖 map、dropped、rewritten、resolved 和冲突时的 at、files、tree、stages。
- 不涉及任何真实仓库：每个场景一个 `tempfile` 临时仓库。

## T4

### 偏离计划

- 「全部命中 memo」这一段直接调两次 `replay_onto`（同一份 memo），onto 取 `HEAD~11`、提交取 `HEAD~10..HEAD`，
  不经过 `follow`：`follow` 不把 memo 交出来。

### 计划没写的坑

- 10 个提交跟进一次的进程表（2026-12-01 实测）：`merge-tree` 1、`commit-tree` 12、`update-ref` 3、`read-tree` 2、
  `rev-list` 2、`update-index` 2，其余各 1（`add`、`diff-index`、`diff-tree`、`hash-object`、`log`、`ls-files`、
  `mktree`、`write-tree`）。改动前 `merge-tree` 是 10。

### 为什么这么改是安全的

- proc 记录要等 wait 之后才写，所以 `follow` 返回时 merge-tree 的记录数对得上，就说明会话（含第 3 行后断掉的那个）
  都已收掉，没有遗留进程。

## T5

### 计划的错误

- **计划 §1.2 和 Global Constraints 写「`--stdin` 从 2.40 起就有，所以版本下限不变」，这个结论是错的**（独立 review
  高危 1，已核实）。2.40 就认识 `--stdin`，但 2.49.0 之前每条记录写进 stdio 缓冲后不 flush：stdout 是管道时整块
  缓冲，一条约 45 字节的干净记录出不来，git 等下一行、我们等这一行，谁也不动，也没有超时，跟进会永远卡住。核实方法：
  `gh api repos/git/git/contents/builtin/merge-tree.c?ref=<tag>` 取源码，v2.48.1 里没有任何 `flush` / `setvbuf`，
  v2.49.0 有 `maybe_flush_or_die(stdout, "stdout")`（2026-12-01）。计划和原报告的协议实测都用的是 2.51 / 2.55，
  比这个修复新，所以没测出来。跟进的下限是 2.43，装 2.43–2.48 的用户正好落在这个区间。
  修法：`git_cli::MERGE_TREE_STDIN_FLUSHES = 2.49.0`，版本低于它（或不知道版本）时 `MergeSession` 根本不起会话，
  直接走单次调用，不打 warn（这是预期内的老 git，不是会话出错）。计划 §1.2 与 Global Constraints 已同步改正。
  是否有 2.48.x 的补丁版回移植了这个修复没有查，按 2.49.0 卡，宁严勿宽。

### 计划没写的坑

- `tests/no_console_window.rs` 的守卫按文件限定自己 `spawn()` 的次数，`git_cli.rs` 原来是 1。`GitLineSession` 是
  第 2 处，同样用 `ProcTimer` 从 spawn 计到 wait，额度改成 2 并在注释里写明。这条失败是全量测试才暴露的：计划只列了
  重放相关的测试二进制。
- 独立 review 第 2 条：对照测试只靠一次手工变异证明「真的走了会话」，而这个变异只让 3 条变红，另外 3 条冲突场景
  （改/删、二进制、300 个文件）是否走了会话没有证据。改成在 `fault` 里加只增不减的 `session_lines()` 计数，`both()`
  断言走会话那一遍至少有一行是会话答的。14 条全过，所以那 3 条也确实走了会话；当初只红 3 条，是因为变异那次只跑了
  按名字筛出的 3 条（`-- content_conflict_midway conflict_style_zdiff3 chinese_paths`），不是另外几条漏了。

### 为什么这么改是安全的

- 版本门槛有两道测试：`merge_tree_stdin_needs_the_flush_fix_of_2_49`（纯函数：2.48.9 不用、2.49.0 用、版本未知不用）；
  `old_git_never_starts_a_session`（`fault::pretend_git_version` 装成 2.43.0 / 2.48.1，会话行数不增，结果与单次调用
  相同）。把门槛条件变异成恒真之后，后者在 2.43.0 上变红，改回后全绿。
- 开发机是 git 2.51.2，门槛放行，所有已跑过的测试行为不变。

### review 第 5–7 条（Minor，未修）

- 第 5 条：注入的「中途断掉」只走「stdin 已关闭」这条路，外部真实 kill 的「写入断管 / 读到 EOF」没有专门的测试
  （两条路都已读代码确认会退回）。
- 第 6 条：`reap` 里 stdout 读出非 EOF 的错误时直接 wait，理论上 git 还在写会卡住；Windows 上断管映射成 EOF，几乎不会发生。
- 第 7 条：预算测试里的 `rev` 辅助函数没检查 git 的退出码，失败时报错不直观。

