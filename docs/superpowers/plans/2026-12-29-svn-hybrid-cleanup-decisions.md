# SVN 混合模式优化实现日志

计划：`2026-12-29-svn-hybrid-cleanup.md`。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 1 补 `revert` 守卫 | 完成，用户已在真实窗口验收（2026-12-29） | `commit_ops.rs`、`tests/svn_group_commit.rs` | 新用例修之前失败、修之后通过；全量 `cargo test` 150 个测试程序 3144 条通过、7 条 ignored；fmt、clippy 无告警 |
| 1b 去掉按组提交后多余的提醒 | 完成，用户已在真实窗口验收（2026-12-29；按 review 补的一处 2026-12-30） | `svn_follow.rs`、`tests/svn_group_commit_follow.rs` | 新用例修之前失败、修之后通过；全量 `cargo test` 3148 条通过、7 条 ignored；gpui 473 条通过；fmt、clippy 无告警 |
| 2 搬走放错位置的函数 | 完成，已合并（PR 296，2026-12-30） | `svn_journal.rs`、`svn_follow_report.rs`、`svn_basemap.rs`、`svn_sync_out.rs`；日志 `2026-12-29-svn-hybrid-cleanup-task2-decisions.md` | 不改行为；全量 `cargo test` 3157 条通过、7 条 ignored；gpui 561 条通过；fmt、clippy 无告警；独立 review 无阻断 |
| 3 收拢归属判断 | 完成，已合并（PR 297，2026-12-30） | `svn_attribution.rs`、`svn_follow.rs`；日志 `2026-12-29-svn-hybrid-cleanup-task3-decisions.md` | 不改行为；全量 `cargo test` 3157 条通过、7 条 ignored，之后补的一个用例单独跑过；gpui 561 条通过；fmt、clippy 无告警；独立 review 无阻断 |

## Task 1

### 偏离计划

- 计划侧栏稿写测试放 `svn_write_guard.rs`，实际放 `svn_group_commit.rs`：那边只扫源码，造「写回失败」现场的 fixture 都在这边。

### 计划的错误

- 无。

### 计划没写的坑

- 修之前的真实后果（Windows，fixture 实测），磁盘上 `Code/A.cs` 停在只含一组改动的版本时：
  - 撤销的提交改过 `Code/A.cs`：git 因为文件有未提交的改动而拒绝，错误码 `git_cli`；
  - 撤销的提交只改别的文件：**成功**，HEAD 在按组提交恢复之前移动。
  两种都没有丢改动。所以这是守卫不一致，不是数据丢失。
- 其他不走 `trait Vcs` 的写操作逐个看过，没有同类漏洞：
  - `operation.rs` 的继续 / 放弃：有任何 journal 都拒绝；
  - `svn_local_only_edit.rs`、`svn_restore_local_only.rs`：拿锁之后有 journal 就拒绝；
  - `conflicts.rs` 的两个解决入口只处理 index 里有冲突条目的文件，按组提交要求 git 空闲才开始；
  - cherry-pick、tag、远程、worktree：混合仓库里由 `require_capability` 整个挡掉。

### 为什么这么改是安全的

- 只在 `RepoKind::SvnHybrid` 里查，普通 git 仓库不走这条路。
- 守卫只读 journal 和磁盘；没有按组提交的 journal 时直接放行。磁盘写回之后也放行，测试覆盖了恢复后 `revert` 成功。

## Task 2（开工前的核对）

- `attached_branch` 三份**不合并**：错误码（`svn_follow_*` / `sync_in_*` / `sync_out_*`）与文案各说各的流程，合并后要把它们当参数传，不比现在简单。
- `is_ancestor` 三份**不合并**：`sync_in`、`sync_out` 两份用 git CLI，失败时的错误码不同；`git_read` 那份走 libgit2，错误也不同。
- `parse_committed_rev` 两份逐字相同，合并。
- 并发中的 PR 293 改 `svn_follow.rs` 的 `Who`、`prepare` 与 `plan_other`。Task 2 / 3 不搬 `Who`，避开它改的行。

## Task 1b：按组提交后不再提醒「没换成 SVN 版本」

用户验收 Task 1 时发现的，要求在同一个 PR 里修。

### 现象

两组改动在同一个文件上，按组只交 A。点「恢复」后的跟进报告把 B 列进「没换成 SVN 版本的路径」并要求确认。
fixture 里还复现出第二种：交过的提交排在没交的后面时，它明明已经被丢弃（内容都在 SVN 上），也被列了进去。

### 做法

- 重放后变空、已丢弃的提交一律不列：分支上没有留下它的改动。
- 文件最近一次 SVN 提交就是按组提交那一次时，记录之外的提交（用户自己没选）不列。
- 只改报告，不改重放时换不换。性能记录里的数量也不变。

### 为什么这么改是安全的

- 按组提交之后又有人交过同一个文件（新基线里的 revision 更大）时照旧提醒：可能是用 TortoiseSVN 只交了一部分。
  用例 `a_later_partial_commit_of_the_group_left_behind_is_still_flagged` 钉住。
- 记录里的提交没被丢弃、又没换成 SVN 版本时照旧提醒。用例 `a_selected_commit_that_stays_on_the_branch_is_still_flagged`。
- 「和磁盘对不上」的检查是另一节，不受影响。
- 代价：按组提交之后同事紧接着交了同一个文件时，仍会多提醒一次。

### 偏离计划

- 计划写「除了 `revert` 会多一种拒绝，跟进、更新、提交的结果都不变」，这里改了跟进报告列出的内容。
  原因：用户验收 Task 1 时要求在同一个 PR 里修。

### 独立 review（2026-12-30）

结论可以合并，没有阻断问题。提出的三条都已修：

- 「选中的提交仍要提醒」没有用例钉住：补了上面那个用例。
- 按组交了一组、再用 TortoiseSVN 交完剩下的，剩下的那组已被丢弃却仍被列出：改成丢弃的一律不列，
  用例 `nothing_is_flagged_once_the_rest_is_committed_too`，修之前失败。
- 本节「偏离计划」原来没写。

没有处理的一条：`revert` 的检查与执行之间不持锁，与其他写操作的写法相同，原来就有。

### 计划没写的坑

- 这段代码在归属判断里，Task 3 的 PR 把它移到了 `svn_attribution.rs`。两个 PR 合并时要把这处改动一起搬过去。
