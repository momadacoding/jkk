# 跟进 F2 ①：按 reflog 认「早于这次 SVN 提交」的本地提交 + 失焦快照留痕 —— 实现日志

来源：2026-11-30 使用报告「11-28 把 2 个本地提交合并成一次 TortoiseSVN 提交（r40198）后，跟进一直卡在中间版本的
冲突上」。没有单独的计划文件，按报告 §6 的推荐拆：A 和 D 全做，C 只做横幅点名那一半。B 不做（报告：判定范围太大，
等「部分提交」那个问题选定方案后一起考虑）。

## 进度总账

| Task | 内容 | 状态 | 产出 | 验证 |
|---|---|---|---|---|
| T1 | A：有钩子事件时，用 HEAD 的 reflog 取 SVN 提交开始那一刻的 HEAD，它的祖先在这次提交的路径上走 F2 ① | 完成 | `git_read::head_before`；`svn_follow.rs` 的 `SupersedeSource`、`reflog_sources`，`supersede_plan` 改成按多路线索 | `tests/git_read.rs` 3 条、`tests/svn_follow_hooks.rs` 5 条；去掉 `reflog_sources` 那一行时 4 条正向跟进用例都失败（第 1 条复现了现场的 `svn_auto_follow_conflict`），去掉 review 加的两道防护时对应用例失败 |
| T2 | D：失焦快照每次跳过 / 写入都留痕 | 完成 | `markOnBlur` 返回原因；`repoStore` 记 `svnFollowMark.blur`；后端记 `followMark.written` / `followMark.skipped` / `followMark.cleared` | `tests/vitest/svnSync.test.ts` |
| T3 | D：跟进准备时把 F2 ① 用了哪些线索、换了什么写进 perf 日志 | 完成 | `follow.supersede` 记录 | 编译与全部跟进用例通过；内容没有单独断言（见下） |
| T4 | C：横幅点名冲突文件时说出「你自己在 rN 也提交过它」 | 完成 | `AutoConflictFile.mine_rev`；`describeAutoFollowConflict` | `tests/vitest/svnFollow.test.ts`、`tests/svn_follow_hooks.rs`、`tests/svn_backend.rs` 序列化契约 |

## 决策条目

### T1：reflog 线索

**偏离报告**

- 报告写「用分支 reflog」。实际用 **HEAD 的 reflog**：TortoiseSVN 提交的是工作副本，工作副本对应的是 HEAD，不是某条
  分支。提交期间切过分支时，HEAD 的 reflog 给的正是那一刻检出的内容；分支 reflog 反而可能是一条当时没检出的分支。
- 报告写「它和它的祖先就是早于这次 SVN 提交的本地提交，再走原有的 `supersede_safe`」。照做，另外加了两条限制
  （都来自独立 review，见下）：路径要在这次跟进的外部变化里、且新基线里这个文件的最后修改 revision 不早于那次
  提交；这一路的 HEAD 取「那一刻的 HEAD」与当前分支顶端的 `merge-base`。

**计划没写的坑**

- reflog 只记到秒。第 S 秒的记录只有 `(S+1) * 1000 <= t_commit_ms` 时才确定早于提交开始，同一秒的不算
  （`git_read::head_before`）。往旧了取只会少认，方向保守。
- reflog 的时刻来自提交者时间，测试里可以用 `GIT_COMMITTER_DATE` 造（`tests/git_read.rs`、`svn_follow_hooks.rs` 的
  `commit_all_at`）。
- 测试的分支顶端若与 SVN 版本完全相同，跟进会直接整条落到基线上，根本走不到重放，用例在没修之前也是绿的。
  现场的 work 还有 25 个别的提交，所以用例都加了同事在同一文件别处的改动或别的本地提交。
- 「分支落后」的形状（11-30）用「钩子没注册时先跟进一次：冲突、只发布基线、事件留在收件箱」造出来，再在钩子健康时跟进。

**为什么这样改是安全的**

- `head_before` 返回的 commit 在提交开始前就存在，它的祖先也都是：都是 SVN 提交之前的工作，与快照 HEAD 的祖先同一个
  含义。之后才有的 commit（新提交、amend、rebase、跟进重放出来的）oid 都是新的，不会是它的祖先。用例
  `work_committed_after_the_tortoise_commit_is_not_superseded_by_reflog` 钉住这一点。
- 分支的基线若已经含这次提交，分支上的 commit 都晚于那条基线，也就晚于这次提交，不会被认成早于它。
- 认出来之后仍逐个过 `supersede_safe`，和快照一路完全相同：干净合并必须等于 SVN 版本，冲突时冲突块以外必须逐行一致。
  原有的「部分提交」「挪行」「UTF-16」「前面没通过后面也不换」用例全部照旧通过。
- 多路线索合在一起：每路只覆盖分支的一段前缀，越往新能换的路径越少，所以前面 commit 上「不在线索里」的路径到后面也
  不会重新变成能换。`supersede_plan` 把每个 commit 能换的路径取成各路并集，其余照旧按「没通过就挡住后面」处理。
  只有快照一路时与改动前逐字等价（`commits_before_mark` 的 `rev-list head --not new` 与 `commits_between(new, head)`
  是同一个集合，删掉了前者）。
- 钟被往回拨过时可能取到晚于提交的记录。这与快照的前提相同（`FollowMark::at_ms` 与钩子时刻比先后，也是本机钟），
  没有另加防护。

**已知限制**

- 部分跟进（留下冲突文件）会在收尾时清掉收件箱里的事件，留下的文件下次跟进时没有事件可用，reflog 这一路也帮不上
  （`with_hooks_work_committed_after_a_held_back_tortoise_commit_is_not_superseded` 的形状照旧 NeedsManual）。这是改动
  之前就有的行为，与「部分提交」那个问题一起考虑。
- 没装钩子时没有提交开始的时刻，这一路不存在，退回只看快照。

### T2 / T3：留痕

**偏离报告**

- 报告方案 D 只说「失焦快照每次跳过都记进 perf 日志」。另外加了三处，都是现场倒推时缺的：
  - 后端 `svn_follow_mark` 在同步锁被占时直接返回成功，前端以为写了。现在记 `followMark.skipped`。
  - 跟进收尾写的快照不经过前端的 invoke，日志里看不到。现在不管哪条路写的都记 `followMark.written`（带 HEAD、基线、
    时刻、是不是收尾写的）。写不成被清掉时记 `followMark.cleared`。
  - 每次准备跟进记 `follow.supersede`：用了哪份快照、收件箱里每次提交的 revision / 开始时刻 / 是否晚于快照、是否落后、
    每路线索的 HEAD 与路径、每个 commit 换了几条路径、哪些没换。
- 前端记录带 `trigger`（`blur` / `tab`）。只有当前标签挂 blur 监听，切标签走另一条路，报告 §4.3 把这条列成了未知原因之一。

**计划没写的坑**

- release 构建没有 `tauri_plugin_log`（`lib.rs` 只在 `debug_assertions` 下装），`log::info!` 在用户机器上不落盘。
  现场能看的只有 `--perf` 的记录文件，所以留痕都走 `perf::mark`，`log::*` 只是开发时的辅助。
- perf 记录的 `kind` 原来只有前端写 `mark`，Rust 侧没有。设计 §4.2 本来就允许 `mark`，新增 `perf::mark` 只是 Rust 侧入口，
  `perf-summary.mjs` 按 `kind + name` 分组，不受影响。

**为什么这样改是安全的**

- 关闭记录模式时 `perf::mark` 只多一次 `OnceLock::get`，闭包不执行，不构造 JSON。
- `markOnBlur` 的判定条件没有改，只是把 `false` 换成了原因。原来唯一的调用方不看返回值。
- `follow.supersede` 里路径最多列 20 条，oid 截到 10 位，不会把整份提交清单写进日志。

### 独立 review（`/code-review high`）发现并已修复

| 条 | 问题 | 修法 | 回归用例 |
|---|---|---|---|
| 1（重要） | 性能记录里带了文件路径、分支名、错误原文，违反性能记录设计 §4.5 与 AGENTS.md §11 | `follow.supersede` 摊平成标量：数量、revision 号、毫秒时刻、10 位 oid；`followMark.written` 只记是否游离；`followMark.cleared` 只记错误码；后端跳过原因、前端出错都改成固定代码 | 无断言（记录内容没有测试入口），逐条人工核对 |
| 2（重要） | reflog 的时刻是提交者时间，`GIT_COMMITTER_DATE` / `rebase --committer-date-is-author-date` 能往回改；之后的移动带着更早的时刻会被当成「之前」 | `head_before` 选中的记录之前（更旧）只要有比它晚的时刻，就判成不可信、返回 `None` | `head_before_does_not_trust_a_reflog_whose_times_go_backwards`；去掉防护时失败 |
| 3（重要） | 只要求路径在这次的外部变化里，没要求我那次提交在新基线里；二进制、删除这类 `supersede_safe` 直接放行的文件会丢改动 | 新基线里这个文件的最后修改 revision 不早于我的提交才认；删掉的路径不认 | `a_tortoise_commit_not_yet_in_the_new_baseline_is_not_used_by_reflog`；去掉过滤时失败 |
| 4（小） | 托盘那句仍只写最后改它的同事 | `conflict_names` 与横幅同一套说法，抽出 `my_commit_rev` | `the_auto_conflict_names_my_own_tortoise_commit_on_the_file` 断言托盘原文 |
| 5（小） | `markOnBlur` 在写完之后才看有没有戳，途中焦点检测填上戳会把「没比戳」记成比过 | 比较之前取 `hadStamps` | `写的途中焦点检测填上了戳：仍记成没比过戳` |
| 6（小） | 那一刻的 HEAD 可能是别的分支或翻历史时检出的旧 commit，会为一段不重放的历史逐个核对 | 取它与当前分支顶端的 `merge-base` 作为这一路的 HEAD | 已有用例覆盖正常形状；没有单独造「检出旧 commit」的用例 |

第 1 条的取舍：oid 不是仓库内容，现场倒推要拿它对 reflog（这次报告就是这么查的），所以保留 10 位；revision 号与
毫秒时刻同理。偏离设计 §4.2「meta 只放短的固定字符串」：`sources`、`commits`、`hookCommits` 是拼起来的字符串，
内容只有 oid、数字和固定符号。

第 6 条的代价：其他分支不再受 reflog 这一路的好处，只能靠快照一路，与改动前相同。

第 3 条的已知盲区：「文件最后修改 revision ≥ 我的提交」说明工作副本里这个文件已经到了那次提交之后，新基线就是
从工作副本录的，所以含那次提交。混合 revision 下其他文件不受影响，判定只看这一个文件。

### T4：横幅点名

**偏离报告**

- 报告方案 C 有两半：横幅点名，以及「整个文件取 SVN 版本不丢东西」时给「用 SVN 版本」按钮。只做了前一半。按钮要一个
  可靠的「不丢东西」判定，与方案 B 是同一个问题，留给它。

**为什么这样改是安全的**

- 只多一个字段 `mineRev`，前端按可选处理，旧后端没有时文案与原来相同。序列化契约在 `tests/svn_backend.rs` 里钉住。
- 收件箱里的事件在每次完整跟进收尾时清掉，所以剩下的都是上一次跟进之后的提交，正好是这次重放涉及的那一段。
