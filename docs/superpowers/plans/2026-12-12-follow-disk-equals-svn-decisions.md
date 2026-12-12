# 2026-12-12 跟进：磁盘已等于 SVN 的冲突文件（修法 C）— 决策日志

方向：[2026-12-11-svn-nested-git-design.md](../specs/2026-12-11-svn-nested-git-design.md) §6。没有单独的计划文件，
本文按 Task 记进度与决策。相关的已有设计：
[2026-11-25-follow-resolve-with-disk-design.md](../specs/2026-11-25-follow-resolve-with-disk-design.md)（冲突框里的
「用磁盘上的内容跟进」）、[2026-12-09-follow-commit-during-follow-decisions.md](2026-12-09-follow-commit-during-follow-decisions.md)
「T3 整条路径 supersede」。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| T1 失败用例 | 完成 | `src-tauri/tests/svn_follow_hooks.rs`（修法 C 一节） | 改动前：现场形状 `NeedsManual`、磁盘判定「分支上有 2 个提交改过它」，与现场同一句 |
| T2 第一版：`whole_paths` 自动整条换 | **放弃** | 补丁留在会话 scratchpad，没进仓库 | 新用例通过，但 3 个已有用例失败（见 T2） |
| T3 第二版：冲突框磁盘按钮接住「磁盘 = SVN」 | 完成 | `svn_follow.rs`（`same_as_svn`、`probe_disk`、`DiskVerdict::SameAsSvn`）、`src/engine/svnFollow.ts`、`FollowConflictDialog.tsx` | 见下方「验证」 |
| T4 验证与 review | 完成 | | 见下方「验证」与「独立 review」 |

### 验证（2026-12-12，worktree `svn-follow-disk-equals-svn`）

- Rust（review 修复之后重跑）：`cargo fmt --check`、`cargo clippy --all-targets` 无告警；`cargo test --lib` 266 过；
  `svn_follow` 155 过；`svn_follow_hooks` 57 过；`svn_follow_resolve_with_disk` 10 过；其余 `svn_follow_*` 测试二进制
  全过；`svn_backend` 37 过。修复之前另跑过 `tsvn_inbox`、`svn_journal`、`svn_leak`、`svn_recheck_wcdb*`、
  `svn_restore_local_only`、`svn_supersede_blobs`，全过；修复只动冲突框的探测与按钮，没再跑。全量会被内存回收，不跑。
- 前端：`pnpm build`、`pnpm test`（2403 过）、`pnpm test:layout`（267 过，有头 Edge；review 修复没动弹框样式，没重跑）。
- 变异核对：把 `same_as_svn` 换成空表，新用例 4 个失败、反例照过；review 的两处修复各自去掉后，对应的新用例失败。
- 真实窗口（`pnpm tauri dev --config` 换 identifier 隔离、确认跑的是本 worktree 的 `app.exe`，临时 SVN fixture）：
  现场形状下横幅「没有自动跟进：…有 1 个文件冲突」；冲突框显示「✓ 磁盘上就是 SVN 的新版本…」与「会去掉」的说明；
  点「用磁盘上的内容跟进」后两个中间版本丢弃、`HEAD:A` = 最终版、`git status` 干净，磁盘文件的哈希与修改时刻前后
  一致。review 修复改了命令签名（多了 `sameAsSvn`），修复之后在新 fixture 上整条重走了一遍，结果相同。
- 真实窗口里看到的问题：报告里「丢弃的 commit」写「内容都已经在 SVN 上」，按 SVN 版本去掉的改动不一定在 SVN 上。
  按磁盘解决过时改成「内容已经在 SVN 上，或者按你在冲突框里的选择用了磁盘上的内容…reflog」，补了用例。

## 动手之前：交接说明的核对

- **交接说明的错误（落点）**：说明把修法 C 写成「手动跟进时」，并要求「在 stash / rebase 动磁盘之前取磁盘哈希」。
  实际 `whole_paths` 只在对象层跟进的 `prepare` 里调用（`supersede_plan`），`manual_follow` 的 rebase 只用快照规则
  （`snapshot_todo`），不走 F2 ①。对象层跟进在 `publish` 之前不写磁盘（`stale_disk_paths` 的说明），唯一写磁盘的
  是发布之后的放回补丁（`with_restore`）。所以「取值点在 stash 之前」在对象层天然成立。
- **改在对象层就够现场用**：现场 20 轮冲突的文件，每轮取新基线一边，结果与跟进前磁盘完全一致，说明冲突都落在
  「磁盘 = 新基线」的那 49 个文件上；另外 15 个磁盘 ≠ SVN 的文件没冲突。对象层接住这 49 个，就走不到手动跟进。
- **没做的（另开处理）**：`manual_follow` 的 rebase 不走 F2 ①，也不认磁盘 = SVN。真有别的文件冲突、只能手动跟进
  时，这类文件仍会在 rebase 里冲突。

## T1 失败用例

- **计划没写的坑：两条「保护」用例第一版测不出东西**。Local-Only 那条第一版在改动前后结果相同（逐个核对本来就
  把后面的提交换掉，补丁行的修改同样被换掉，是 `supersede_plan` 注释里写明的已有代价），改了两次形状才能区分
  「有没有这道保护」。每条保护用例都做了变异核对（关掉保护，用例失败）。
- **两边都删了不需要新分支**：交接说明要求「文件两边都不存在视为相等」。实测改动前就能跟：逐个核对把删除当整个
  文件的操作放行（`a_file_deleted_on_disk_and_in_svn_still_follows`，改动前即通过）。留作回归用例，不加代码。

## T2 第一版：`whole_paths` 自动整条换（放弃）

- 做法照交接说明：`whole_paths` 的判据加上「跟进前磁盘 = 新基线」，碰过它的当前分支提交整条换，0.10.8 的保护
  全部保留。新增用例全过（含变异核对）。
- **放弃的原因：已有的 3 个用例失败，它们钉的是 2026-11-26 的「部分提交」事故**：
  `a_partial_tortoise_commit_with_a_conflict_elsewhere_is_not_superseded`、
  `a_utf16_text_file_is_not_superseded_without_a_line_check`、
  `a_line_moved_before_the_tortoise_commit_is_no_longer_superseded`。前两条的形状是：提交改了两处，用户为了只提交
  一处，**临时把另一处从磁盘上撤掉**，交了 TortoiseSVN。此刻磁盘 = SVN，与现场（中间版本）按内容分不开。整条换
  之后，撤掉的那一处只剩原来的提交（reflog）里有：分支上没了，磁盘上也没有。交接说明「磁盘不丢」的论证漏了这种
  情形——要丢的内容本来就不在磁盘上。
- **与已有设计冲突**：2026-11-25 设计 §3 方案 C（「自动跟进直接按磁盘内容解决，不问」）已经否决，理由是违反
  「冲突要人判断」（条件 7）。自动整条换正是按磁盘内容静默解决冲突，而且 `follow_auto` 也会走到。
- **为什么不是交给用户决定再停下**：有一条不丢东西、也能解决现场的路（T3），先做它；自动版本的补丁留在会话
  scratchpad，用户要零点击可以再议，见 PR 正文。

## T3 第二版：冲突框磁盘按钮接住「磁盘 = SVN」

- **做法**：冲突时探测磁盘（`probe_disk`）多一种结论 `SameAsSvn`：冲突文件 stage 2（SVN 那一边）的 blob 就是新基线
  里它的 blob、两边都是普通文件、磁盘按 `git add` 的过滤规则算出的 blob 与它相同。这种文件取 SVN 那一边，
  不受「只有一个提交改过它」（设计 2026-11-25 §10 问题 3）与逐行核对的限制，也不再按 §10 问题 1 拒绝。不点按钮
  什么都不换；点了走原来的 `follow_with_disk`，发布前照旧复核磁盘没变（`disk_unchanged`）。
- **为什么多个提交也不用归属**：磁盘 = 新基线时，每一轮冲突都取 SVN 那一边，最后的结果就是磁盘，不需要把磁盘
  内容拆给哪个提交。同一个文件在后面的提交里再冲突时，结果相同（同一个 blob），接着用；冲突框里只列一次，
  `commit` 记第一次冲突的那个。
- **偏离交接说明**：
  1. 不是 `whole_paths` 里的自动整条换，而是冲突框里的确认按钮（理由见 T2）。现场从「手动跟进连撞 20 轮」变成
     「冲突框点一次」。
  2. 不要求路径在线索里（交接说明要决定的第 1 点）：按钮由人确认，与已有的「用磁盘上的内容跟进」一样不看线索。
  3. 只处理冲突的那些提交。没冲突、干净合并的提交照常重放，改动留在分支上（比整条换保守）。
- **保护**：
  - 冲突的是 Local-Only 提交：不给按钮，原因写「用 SVN 的版本会把补丁丢掉」（`a_local_only_commit_is_not_resolved_to_svn_by_the_disk`）。
  - 跨分支共享的提交：按磁盘解决的结果本来就不进共享的重放结果（`ReplayOpts::resolved`），另一条分支不受影响
    （`a_branch_sharing_an_intermediate_commit_keeps_its_content_after_the_click`）。
  - 自动跟进不探测磁盘（`DiskUse::Off`），照旧停下（`auto_follow_does_not_drop_commits_because_the_disk_equals_svn`）。
  - 只经失焦快照进来的提交：与这条路无关（不经 F2 ①），没有对应用例。
- **语义代价，冲突框写明**：点了之后，冲突提交对这个文件的改动从分支上去掉，只改了它的提交整个变空丢掉，原来的
  提交在 reflog 里（`a_change_undone_on_disk_leaves_the_history_only_after_the_click`，含「不点不换」的断言）。
  冲突框里这种文件的说明是「✓ 磁盘上就是 SVN 的新版本。用它跟进的话，你的提交对这个文件的改动会从分支上去掉」，
  对比按钮比的是「SVN 新版本 vs 你的提交」，让人看清会去掉什么；按钮上方那句另外写出几个文件、可以从 reflog 找回。
- **改了已有用例的预期**：`svn_follow.rs` 的 `follow_conflict_publishes_only_baseline` 原来断言磁盘 = SVN 时不给
  按钮（「第一版不给」），现在给，断言 `SameAsSvn`。这正是设计 §10 问题 1 推迟的那一项。
- **可执行位**：`core.fileMode` 为真（只在非 Windows 上看）时要求磁盘的可执行位与 SVN 一边相同；Windows 上
  默认为假，git 不看可执行位。这一支在 Windows 开发机上测不到，没有用例。
- **为什么这么改是安全的**：
  - 不点按钮时行为与改动前完全相同：只是 `NeedsManual` 里多了能用的结论，分支、索引、磁盘都不动（用例断言 HEAD 不变）。
  - 点了之后不写工作区（用例逐字节、逐修改时刻比对整个工作区）；换进提交的是新基线已有的 blob，不是磁盘内容。
  - 磁盘在弹框之后变了：`disk_unchanged` 复核失败，重新准备、重画冲突框（已有机制）。

## 独立 review

`/code-review high`（独立 agent）报了 2 条，都是 important，都已修复：

1. **冲突框说到的做不到**：`SameAsSvn` 只解决重放时冲突的那些提交。后面的提交只改了同一个文件的别处时重放不冲突，
   改动叠在 SVN 版本上留在分支上；冲突框却说「会变成磁盘上的样子、改动会去掉」。原来「只有一个提交改过它」的
   前置检查在这条路上被绕过了。修法：试重放成功之后核对每个按 `SameAsSvn` 用过的文件在结果里仍是新基线的
   blob（`same_kept`），不是就改判为不能用（「分支上还有别的提交改过这个文件…」），不给按钮。
   用例：`a_later_commit_touching_another_part_of_the_file_keeps_the_disk_button_off`。
   为什么不直接把这类文件也算成「最后一定是 SVN 版本」：那等于自动替用户丢掉一个没冲突的提交的改动，人没看到。
2. **点按钮时结论变了没重画**：冲突框里 A 是「合并结果能用」（没有「会去掉」的说明），框开着时把磁盘 revert 成
   SVN 版本，点下去重探成 `SameAsSvn`，`used ⊆ files` 照过，提交对 A 的改动就被去掉了。修法：前端把冲突框里标成
   `sameAsSvn` 的文件一起交给 `svn_follow_with_disk`（新参数 `sameAsSvn`），后端重探的集合与它不同就回到冲突框。
   用例：`a_merge_result_reverted_to_svn_after_the_dialog_redraws_the_dialog`。
   命令签名改了，前后端同步，真实窗口里重走过（见「验证」）。
