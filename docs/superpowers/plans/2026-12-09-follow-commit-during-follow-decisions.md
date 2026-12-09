# 2026-12-09 跟进进行中提交 — 决策日志

计划：[2026-12-09-follow-commit-during-follow.md](2026-12-09-follow-commit-during-follow.md)

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| T1 still_valid 看新增节点 | 完成 | `svn_follow.rs`（`still_valid`、`committed_after_recording`） | 新用例改前失败（`svn/base:Code/N.cs` 不存在）、改后通过 |
| T2 收件箱清理 | 完成 | `svn_follow.rs`（`prepare` 的 `started_ms`、`Partial`、`Plan`、`touches_held`、`fault::Point::Recorded`） | 两条新用例改前失败（收件箱 0 条）、改后通过 |
| T3 整条路径 supersede | 完成 | `svn_follow.rs`（`supersede_plan`、`whole_paths`） | 新用例改前 `NeedsManual`（与现场同一句「分支上有 2 个提交改过它」）、改后通过 |

全部验证（2026-12-09，worktree `follow-commit-during-follow`，含 review 修复之后重跑）：`cargo fmt --check`、
`cargo clippy --all-targets` 无告警；`cargo test --lib` 262 过；`svn_follow_hooks` 48 过；跟进相关的 28 个测试二进制（`svn_follow*`、`tsvn_inbox`、`svn_backend`、`svn_journal`、
`svn_leak`、`svn_recheck_wcdb*`、`svn_restore_local_only`、`svn_supersede_blobs`）分三批全过。其余测试二进制没跑：
改动只在 `svn_follow.rs`，全量会被内存回收。

## 计划之前：排查报告的核对

- **计划的错误（报告 4.3 / P1「加 `ext.added`」）**：`External` 没有 `added` 字段，`changes` 收 diff-tree 里
  除 `D` 以外的全部条目（`svn_follow.rs` `External::read`），新增文件本来就是 F2 ① 的候选；有钩子事件时
  `mine` 直接取事件路径，不经过 `ext`。第二次跟进没有 F2 ① 日志，是证据被清掉了（问题 2）。这一条不做。
- **报告的 P0 收件箱判据「事件路径没进新基线树就不清」不够**：step.py 在树里，只是停在 r74070，路径判据
  照样会清掉 r74164 的事件。改成按「部分跟进留下的文件」判，见 T2。
- **报告第 8 节的失败路径用例不做**：工作区出现未版本化文件不该让复核返回 `Changed`，那不是 SVN 内容，
  构建产物会让自动跟进一直「仓库在变」。T1 只看已提交的版本化文件。
- **P2「跟进进行中避免提交」的文档提示不做**：T1、T2 修好后这个时序不再出错，提示反而误导。

## T1 发布前复核看新增的已提交文件

- **计划没写的坑：不能只比路径**。录制的节点表来自 `svn status`，含未版本控制的条目；复核时多半读 wc.db，
  没有它们。现场两个新文件提交前就在磁盘上（`?`），提交后路径不变。所以两边用同一个判法筛出「已提交的
  版本化文件」再比：有 `node_rev` 和 `commit_rev`、不是 copied、item 不是 added / replaced / unversioned /
  ignored / external。
- **偏离计划：只看文件，不看目录**。两条读法给目录的形状不完全一样（`svn_wcdb::node_statuses` 的说明），
  按目录比容易误报 `Changed`；新目录里的文件会被算到，空目录对基线内容没有影响（floor 的变化 `compute_map`
  本来就比得出来）。判文件用磁盘上 `is_file()`。
- **为什么这么改是安全的**：多判一次 `Changed` 只是释放锁、重新准备一遍（`MAX_ATTEMPTS` = 2），一个 ref
  都没动；连续两次都变，自动跟进跳过（「仓库一直在变」），手动跟进报同样的错，都不写仓库。

## T2 收件箱清理

- **计划没写的坑（真正的机制）**：现场两条 F2 ① 日志（18:27:33、18:27:43）是 `prepare_auto` 的两遍。第二遍
  是部分跟进，复用第一遍 18:27:18 的录制（`partial: Some(p) => p.rec.clone()`），却在 `Who::gather` 里重新
  取截点。另外即使没有部分跟进，`gather` 也排在录制之后，截点天生晚于录制。
- **做法**：截点取 `min(读收件箱的时刻, 准备开始的时刻)`；准备开始的时刻在读工作副本之前取，部分跟进的
  第二遍沿用第一遍的（`Partial::started_ms`）。另外碰到 `held_back` 文件的事件不清（路径相同，或者事件路径
  是它所在的目录）。
- **偏离计划：加了注入点 `fault::Point::Recorded`**。录制与读收件箱之间没有可注入的位置，测不了「录制之后
  到的事件」。只在测试线程上起作用，与其他注入点同一套。
- **为什么这么改是安全的**：只会让收件箱少清、不会多清。多留的事件下一次跟进会再读到：路径已经在基线里
  的，`ext.changes` 不会再带进来，reflog 一路按 `rev_in_new` 过滤掉；`committed_after_mark` 看提交开始时刻，
  收尾快照晚于它，也不会算「快照之后」。之后的跟进照常按截点清掉，最多留 `EVENT_TTL_MS`（14 天）。

## T3 整条路径 supersede

- **做法**：线索里的路径（有事件或快照为证）在分支顶端与新基线里是同一个普通文件、同一个 blob 时，分支到
  顶端为止碰过它的 commit 都换成 SVN 版本，不逐个核对、不受前面没通过的挡。线索之后才有的 commit 也一并
  放进 `chain`。
- **偏离计划：比的是分支顶端（`old_head`），不是线索的 `head`**。现场 step.py 的最终版提交在 r74164 提交
  之前还是之后不确定；用顶端比，两种情况都覆盖。顶端与 SVN 相同时，整条换掉之后重放到顶端内容不变，丢的
  只是中间版本的历史，所以线索之后的 commit 一并换也不丢东西。
- **不整条换的情况**：Local-Only commit 碰过这条路径（补丁与「SVN 已含补丁」叠在一起，交给 F3 与泄漏检查）；
  分支上有合并提交；读树条目或列 commit 出错。都退回原来的逐个核对。Local-Only 这一支没有单独的用例：
  它只会让整条换不发生，行为与改动前相同。
- **改了已有用例的预期**：`a_later_commit_is_not_superseded_on_a_path_an_earlier_commit_kept` 原来分支顶端
  就是 SVN 版本，现在走整条换，两个 commit 都换掉（结果仍是 D、B 没回来）。为保住它原来要防的形状（只换
  后一个会把 B 带回来），给它加了一个之后的 commit C3，顶端与 SVN 不同，仍逐个核对、断言不变；原形状另起
  `a_debug_line_does_not_come_back_when_the_tip_equals_svn`。
- **自查发现并修掉的数据丢失**：重放结果按 commit 跨分支共享（`memo`，`plan_other` 用同一份
  `superseded`），而「顶端与 SVN 相同」只对当前分支成立。另一条分支从带调试行的中间版本分出去时，整条换会
  把那条分支上的调试行静默丢掉（`a_commit_shared_with_another_branch_is_not_superseded_by_this_tip`，修前
  side 上的文件变成了 SVN 版本）。改为：被其他本地分支共享的 commit（线性分支上就是与各分支公共祖先及更早的
  那段）碰过的路径不整条换，退回逐个核对。代价：现场若有别的分支从这些中间提交分出去，step.py 这类冲突仍会
  出现，与改动前相同。
- **独立 review（`/code-review high`）发现并修掉的数据丢失**：整条换原来作用到 `chain` 里的所有 commit，
  包括只经失焦快照那一路进来、不在当前分支上的 commit（快照写在别的分支上时），这些 commit 连核对都跳过了，
  另一条分支跟着重放会丢改动（`a_commit_reached_only_through_the_mark_is_still_checked`，修前 side 上的调试行
  没了）。改为只对当前分支到 `tip` 的 commit 强制换，其余照旧走 `supersede_safe`。
- **第二轮独立 review 发现并修掉的回归**：整条换原来给当前分支上每个 commit 都换这条路径，没碰过它的也算。
  前面的 commit 里这条路径还是目录时，重放取条目报「不是文件」，整次跟进变成内部错误
  （`a_whole_path_that_was_a_directory_earlier_does_not_break_the_follow`，修前 `Refused svn_follow_replay_failed`）；
  每个 commit 还要多读两次树条目。改为只对碰过它的 commit 换它碰过的那几条；碰过它的 commit 或父提交里它
  不是普通文件时不整条换。
- **改动之前就有的问题（没修，记下）**：线索里的 commit 本身碰到「这条路径在该 commit 里是目录」时，
  `pre_check` 按「不是普通文件、整个文件的操作」直接放行进 `safe`，重放同样会报「不是文件」。第二轮用例第一版
  就是撞上的这一支，所以改成目录 commit 落在线索之后的形状，只测本 PR 引入的那一支。要修得改 `pre_check`
  对目录的判法，影响原有 F2 ① 的语义，另开处理。
- **计划没写的坑**：新用例第一版分支上只有 A 的两个提交，顶端整体等于新基线，走「整条直接落到基线」的捷径，
  没复现冲突。加一个别的本地提交（B）后复现出与现场同一句「分支上有 2 个提交改过它」。
