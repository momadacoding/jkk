# SVN 混合模式优化实现日志：Task 3（收拢归属判断）

计划：`2026-12-29-svn-hybrid-cleanup.md`（随 PR 295）。三个 PR 都从 `master` 切出，日志分开写，合并时不冲突。

## 进度

| 步骤 | 状态 | 产出文件 |
|---|---|---|
| 新模块与接口 | 完成 | `svn_attribution.rs` |
| 重放之前的线索搬进去 | 完成 | 同上 |
| 冲突之后的两端判定搬进去 | 完成 | 同上，重放循环留在 `svn_follow::replay_with_two_end` |
| 当前分支、其他分支、手动跟进改用同一个接口 | 完成 | `svn_follow.rs` |

## 接口

- `Attribution::gather(线索)`：一次跟进只算一次，各分支共用；`Attribution::saved`：手动跟进用，只认冲突框那次存下的结论。
- `Attribution::branch(..)` 得到一条分支的 `BranchRule`：`take_svn`（取 SVN 版本）、`unsure`（拿不准）、
  `learn_from_conflict`（冲突后再判一次）、`split_by_reason`（报告里分来源）。
- 各种依据怎么合并、谁优先、Local-Only 例外，都写在模块头，只有这一处实现。

## 偏离计划

- 没有做成「每个提交的每个文件一个枚举值」。重放、报告、手动跟进要的都是「某个提交的一组路径」，
  逐个返回枚举值，每个调用方都要自己再收集一遍。三种结论改用 `take_svn`、`unsure` 和「其余」表示。
- `Who` 与 `paths_after_mark` 留在 `svn_follow`：拼索引也要用它们，不只服务归属判断。新模块通过 `Clues` 只拿需要的线索。
- `FOLLOW_CODES` 移到 `svn_replay`，`local_branches` 移到 `svn_sync_check`：两边都要用，留在 `svn_follow` 会让新模块反过来依赖它。

## 计划的错误

- 无。

## 计划没写的坑

- 手动跟进原来列两遍提交：两端判定那遍出错只记日志，造待重放列表那遍出错才返回。现在只列一遍，出错直接返回。
  错误持续存在时结局相同：原来第二遍也会遇到同一个错误并返回。只有第一遍偶发失败、第二遍成功时不同：原来
  不做两端判定继续跟进，现在直接报错；这时还没写 journal、没动分支，重试即可。

## 为什么这么改是安全的

- `supersede_plan`、`whole_paths`、`shared_with_others`、`group_record_sources` 与 `master` 逐行相同；
  `reflog_sources`、`mine_after_mark` 只把参数 `Who` 换成它们实际用到的那一项。
- 新写的只有合并各种依据的那一层，原来在 `prepare`、`plan_other`、`manual_two_end`、`snapshot_todo` 里各写了一遍。
- 新模块只读，不写磁盘、不动 ref；对外的公共接口、报告与 journal 的格式都没变。

## 验证

| 命令 | 结果 |
|---|---|
| `cargo fmt --check`、`cargo clippy --all-targets`（`src-tauri/`） | 通过，无告警 |
| `cargo test`（`src-tauri/`，150 个测试程序分批并行） | 3152 通过，0 失败，7 ignored |
| `cargo test`、`cargo fmt --all --check`（`gpui/`） | 473 通过；格式通过 |
| `cargo clippy --all-targets -- -D warnings`（`gpui/`） | 不通过：`app/src/shell_tests.rs` 两处未用导入，`master` 上已有，本次没碰 |

测试跑完后只改过三处注释里的引用，之后重跑了 clippy。没有新增测试：不改行为，用现有的跟进用例把关。
没有在真实窗口里走过，前端没改，没跑 `pnpm build` / `pnpm test`。

## 合入 `master`（2026-12-30，PR 295、296 之后）

- 搬走的函数逐个比过，`master` 上只有 `group_record_sources` 变了（多返回 `settled`），照搬到 `svn_attribution`。
- PR 295 在 `prepare` 里加的「哪些不用提醒」并进 `BranchRule::unsure`，条件不变。它要知道哪些提交被丢弃了，
  所以改成重放完成之后才问，参数是丢弃的提交；冲突时不再算，那条路径本来就不用这个字段。
- `FollowReport` 等类型以 PR 296 的 `svn_follow_report` 为准。
- 上面「验证」一节的数字是合入之前的，合入之后的见 PR 的 Test plan。

## 独立 review（2026-12-30）

结论可以合并，没有阻断问题；逐条与 `master` 比过，没有发现行为差别。提出的三条：

- `unsure` 里「两端判定已换掉的不再列」没有用例（缺口原来就有）：补了
  `a_path_refused_by_the_clues_but_recognised_here_is_not_reported_as_unsure`，去掉那道过滤会失败。
- `split_by_reason` 里「两端判定优先于快照规则」仍没有用例：要同一条路径同时命中两者才看得出差别，只影响报告里
  归在哪一节，没有补。
- 模块头把「上一次冲突框的结论」的适用范围写窄了、上面「结局相同」说得太绝对：都已改。
