# SVN 混合模式优化实现日志

计划：`2026-12-29-svn-hybrid-cleanup.md`。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 1 补 `revert` 守卫 | 代码完成，待用户验收 | `commit_ops.rs`、`tests/svn_group_commit.rs` | 新用例修之前失败、修之后通过；全量 `cargo test` 150 个测试程序 3144 条通过、7 条 ignored；fmt、clippy 无告警 |
| 2 搬走放错位置的函数 | 未开始 | | |
| 3 收拢归属判断 | 未开始 | | |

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
