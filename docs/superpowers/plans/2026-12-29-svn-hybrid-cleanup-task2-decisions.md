# SVN 混合模式优化实现日志：Task 2（搬走放错位置的函数）

计划：`2026-12-29-svn-hybrid-cleanup.md`（随 PR 295）。Task 1 的日志在 `2026-12-29-svn-hybrid-cleanup-decisions.md`；
两个 PR 都从 `master` 切出，分开写日志，合并时不冲突。

## 进度

| 步骤 | 状态 | 产出文件 |
|---|---|---|
| `unfinished_for`、`group_commit_unsupported` 移进 `svn_journal` | 完成 | `svn_journal.rs` 及五个调用方 |
| `FollowReport` 等五个类型单独成模块 | 完成 | `svn_follow_report.rs` |
| trailer 的格式化与解析归 `svn_basemap` | 完成 | `svn_basemap.rs`、`svn_baseline.rs` |
| 合并 `parse_committed_rev` | 完成 | `svn_sync_out.rs`、`svn_group_commit.rs` |

## 偏离计划

- `attached_branch`、`is_ancestor` 各三份**没有合并**：错误码与文案各说各的流程，`is_ancestor` 还有一份走 libgit2。
  合并后要把错误码、文案当参数传，不比现在简单。只有 `parse_committed_rev` 两份逐字相同。
- `svn_follow` 用 `pub use` 继续导出报告类型：`FollowOutcome` 里就有它，用 `follow` 的地方不必多记一个模块。
- `From<&Trailer> for BaseMap` 跟着 trailer 一起搬。

## 计划的错误

- 计划说这一步会减少模块循环。直接互相引用的从 18 对减到 11 对，但最大的循环依赖组**还是 48 个模块**：
  `svn_basemap` 出来了，新的 `svn_follow_report` 进去了（它要用 `RestoreOutcome` 等类型，那些模块又依赖 journal）。
  统计方法：去掉注释后，按源码里的 `模块名::` 引用算。

## 计划没写的坑

- 无。

## 为什么这么改是安全的

- 只搬代码。对 diff 的增删行去空白后逐行比对，对不上的只有 `use`、模块路径、文档链接和 `cargo fmt` 的折行。
- 基线记账格式与 journal 的 JSON 字段都没变，由 `svn_basemap`、`svn_journal`、`svn_backend` 三组现有测试钉着。

## 验证

- `cargo fmt --check`、`cargo clippy --all-targets` 无告警；全量 `cargo test` 150 个测试程序 3143 条通过、7 条 ignored。
- `gpui/`：`cargo fmt --all --check` 通过，`cargo test` 473 条通过。第一次和 Rust 测试同时跑时
  `tabs_are_restored_and_read_only_when_looked_at` 失败过一次，单独跑三次、完整重跑一次都通过。
- `gpui/` 的 `cargo clippy --all-targets -- -D warnings` **不通过**：`app/src/shell_tests.rs` 有两个未用的导入，
  `master`（`e050920`）上就有，本 PR 没碰 `gpui/`，不在这里修。

## 合入 `master`（2026-12-30，PR 293、295 之后）

- 冲突一处：`FollowReport` 等类型已搬到 `svn_follow_report.rs`，`master` 在 `svn_follow.rs` 原处改了 `not_rewritten`
  的注释。把那句注释搬到新文件，其余字段与 `master` 逐行比过，没有别的差异。

## 独立 review（2026-12-30）

结论可以合并，没有阻断问题；保序比对确认是纯搬移，落盘格式不变。三条小问题已处理：

- `tests/svn_init.rs` 的注释还指着旧位置，已改。
- `svn_follow_report` 头注释没提剩下的间接循环，已补。
- 循环统计的数字没写口径：前面的「18 → 11 对、最大组 48」是在合入 `master` 之前的 `5e4b09c` 上用脚本数 `use` 导入得到的；
  合入 PR 293、295 之后同一脚本得到的最大组是 49。reviewer 另用 `模块名::` 的数法得到 22 → 15 对、51 → 50。
  数法不同绝对值就不同，互引净减 7 对这个结论一致。
