# SVN 混合模式优化计划

日志：`2026-12-29-svn-hybrid-cleanup-decisions.md`。

目标：补上 `revert` 的守卫漏洞，减少模块循环，把「哪些本地提交已经交到 SVN」的判断收进一个模块。
除了 `revert` 会多一种拒绝，跟进、更新、提交的结果都不变。

## Task 1（PR 1）：补 `revert` 守卫

1. 在 fixture 里造出「按组提交写回失败、磁盘停在只含一组改动的版本」，记录 `revert` 的真实后果。
2. 失败测试：这时 `revert` 必须被拒绝，HEAD 和磁盘都不变；恢复之后放行。
3. `commit_ops.rs` 的 `revert` 在混合仓库里加查 `refuse_while_files_at_target`，普通 git 仓库行为不变。
4. 核对其他不走 `trait Vcs` 的写操作，有同类漏洞一起补。

## Task 2（PR 2）：搬走放错位置的函数，不改行为

1. `unfinished_for` 移进 `svn_journal`。
2. `FollowReport` 及其附属类型移进单独模块，序列化格式不变，旧 journal 照样能读。
3. trailer 的读写统一归 `svn_basemap`。
4. `attached_branch`、`is_ancestor`、`parse_committed_rev` 的重复实现：先比对语义和错误码，只合并真正相同的。

## Task 3（PR 3）：收拢归属判断，不改行为

1. 新模块对每个提交的每个文件给出「保留 / 取 SVN 版本 / 拿不准」和理由。
2. 先搬重放之前的线索：失焦快照、reflog、按组提交记录、上次冲突框的结论、快照规则。
3. 再搬重放冲突之后的两端判定；磁盘内容要用户确认，保持单独一步。
4. `prepare`、其他分支、手动跟进都改用这个接口；优先级和 Local-Only 例外只留一处。

## 执行方式

- 三个 PR 各用独立 worktree，从最新 `master` 切出，都开 Draft。
- Rust 改动跑 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`（按二进制分批）；
  改到 `core` 的公共接口时加跑 `gpui/` 的检查。
- 有可见变化的 PR，合并前由用户在真实窗口验收。

## 不做

- 拆 `Journal`：等下次新增流程时再做。
- 合并「交付」和「按组提交」：要先支持删除和改名，而且会改变产品行为，由用户决定。
