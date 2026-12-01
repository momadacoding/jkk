# 跟进录基线提速 · PR-2（C：发布前复核读 wc.db）实现日志

计划：`docs/superpowers/plans/2026-11-30-follow-record-speedup.md`（随 PR-1，PR 225 合入；PR-1 的日志是同目录的
`2026-11-30-follow-record-speedup-decisions.md`）。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 2.0 worktree、实测 | 完成 | 本文件 | 基点 `3446ac0`（master）；实测见下 |
| 2.1 `svn_wcdb::node_statuses` | 完成 | `svn_wcdb.rs`、`svn_tombstone.rs`（新注入点 `NodeStatusRefused`） | 2.2 的测试 |
| 2.2 等价测试 | 完成 | `tests/svn_recheck_wcdb.rs`、`svn_sync.rs`（`judge_nodes` 改 `pub`） | 等价 7 条、退回 9 条，全过 |
| 2.3 `still_valid` 接入、改遍数断言 | 完成 | `svn_follow.rs`、`tests/svn_follow_scan_budget.rs` | scan_budget 改前失败（仍是 2 遍）、改后通过；跟进两条路（wc.db / 注入退回）各跑通一次 |
| 2.4 全量验证、独立 review、Draft PR | 完成 | 本日志 | fmt、clippy 干净；lib 226 条与 124 个测试二进制全过；review 修复后补跑 `svn_wcdb`、`svn_recheck_wcdb`（19 条 + 1 条手动计时）、`svn_follow_scan_budget`、`svn_follow_carry_sync`、`svn_follow_manual_scan_budget` |

## 决策条目

### Task 2.0

- **偏离计划**：本 PR 的实现日志单独一个文件（`-pr2-decisions.md`）。PR-1 还没合入 master，PR-2 从 master 切出；两边都往
  同一个 `-decisions.md` 里加内容会在合并时撞成 add/add 冲突。
- **计划没写的坑**（2026-12-01 临时仓库实测，SVN 1.14.2-SlikSvn，`svn status -v --xml --no-ignore --ignore-externals`；
  脚本与 fixture 在会话 scratchpad，未进仓库）：

| 形态 | wc.db（NODES，按 op_depth） | svn status | 结论 |
|---|---|---|---|
| 未改 / 改过 / 丢失文件 | 0 normal | normal / modified / missing，rev = revision，commit = changed_revision | 推成 item normal，两个 revision 照抄 |
| 丢失的目录（整个删掉） | 目录与子项都是 0 normal | 目录**和子项**都列成 missing，带 revision | 与 wc.db 一致，不用特判 |
| `svn rm` 文件 / 目录 | 0 normal + 上层 base-deleted（目录的每个子项都有） | deleted，rev / commit 取 BASE | 推成 deleted |
| `svn add` 文件 / 目录 | 只有上层 normal，repos_path 空；目录里的子项各自一层（op_depth = 自己的深度） | added，rev = -1（解析成 None），没有 commit | 推成 added |
| `svn cp` 文件 / 目录 | 只有上层 normal，repos_path = 复制源；revision 是复制源的 | 复制根 added、copied，rev 没有，commit = 复制源 changed_revision；**目录里的子项是 item normal、copied** | 复制根（op_depth = 自己的深度）推成 added，子项推成 normal，都 copied、没有 node_rev |
| `svn mv` | 目标 moved_here = 1；源的 base-deleted 层带 moved_to | 目标 added copied moved-from，源 deleted moved-to | 退回 svn（计划原定） |
| 替换（rm + add / rm + cp） | 0 normal + 上层 normal | replaced | 退回 svn |
| switch | BASE 的 repos_path 不是单元路径接相对路径 | normal，switched | 退回 svn |
| 文件 external | BASE 行 file_external = 1；EXTERNALS 一行 kind file | **照样列出**（`--ignore-externals` 挡不住），item normal 带 revision | 退回 svn |
| 目录 external | EXTERNALS 一行 kind dir，有自己的 wc.db | 外层只列一条 item external、没有 revision | 推出标记，再进它自己的 wc.db |
| 定义了但没检出成功的 external | EXTERNALS 里没有这一行 | 不列 | 不用处理 |
| 文本冲突、树冲突 | ACTUAL_NODE.conflict_data 非空 | conflicted / tree-conflicted | 退回 svn |
| changelist | ACTUAL_NODE.changelist | 在单独的 `<changelist>` 块里，字段相同 | 照抄 |
| 稀疏目录 | depth = empty 等 | 目录列出，子项没有 | 退回 svn（计划原定） |
| not-present、excluded | 0 not-present / excluded | 不列 | 不推 |
| 只剩未版本控制文件的受控目录 | 子项只有 not-present | 未版本控制的文件照样列出 → 该目录在 `dir_revs` 里算目录 | 退回 svn（计划 §4.3 的规则） |
| 只剩被忽略文件的受控目录 | 同上 | ignored 条目被 `read_node_status` 丢掉，**但** `svn rm --keep-local` 留下的文件是 unversioned | 规则一样退回，保守 |

- **为什么安全**：只在 scratchpad 的临时仓库里跑，没碰任何真实仓库。

### Task 2.1 `node_statuses`

- **偏离计划**：`svn cp` 没有退回，按实测支持：复制根（op_depth = 自己的深度）推成 added，复制进来的子项推成 normal，
  都 copied、没有 `node_rev`、commit 是复制源的。计划原表只写了复制根。
- **偏离计划**：计划写「一个带 revision 的节点都没有时返回 Err」。实现里照写了，但实际走不到：单元的根必须是 BASE 里
  normal 的节点（否则先以「单元的根认不出」退回），而它一定带 revision。留着当防线，没有专门的测试。
- **计划没写的坑**：
  - 退回原因分「类别」与「细节」：类别是固定文字，进性能记录（`fallback`），能按类计数；细节带路径，只进日志与 `Err` 文本。
  - 白名单的大小写与 wc.db 不同时，按字节查不到根，以「单元的根认不出」退回（不猜大小写）。svn 那条路能走，结论不受影响，
    只是这种配置下省不了时间。
  - 写锁不分子树，任何一行 `WC_LOCK` 都退回，与 `floor_shapes` 同一个口径。
- **为什么安全**：只读打开（`SQLITE_OPEN_READ_ONLY`），一个读事务里读完一个 wc.db；认得出的形态逐条对照实测表；
  认不出就整次退回原来的 svn 路径，结论与原来相同。

### Task 2.2 等价测试

- 每个场景同一工作副本走两条路：推出的节点与 svn 那份的「调用方看得见的投影」逐条相等（modified / missing / obstructed
  记成 normal，去掉 unversioned / ignored），`compute_map` 与 `judge_nodes` 的结果逐项相等。投影相等比只比两个函数的
  结果更严：不相等时能看到是哪个节点、哪个字段。
- 等价场景：干净但领先基线；本地改、丢、删、加、复制（含目录）、changelist；删掉的目录与磁盘上整个没了的目录；
  混合 revision；目录 external；空的受控目录。
- 退回场景：只剩未版本控制文件的受控目录、替换、move、冲突、switch、file external、稀疏目录、update 半途被打断
  （写锁或 WORK_QUEUE）、白名单大小写不同 / 不存在、白名单不在任何工作副本里。
- **偏离计划**：`judge_nodes` 从 `pub(crate)` 改成 `pub`，只为集成测试能调；文档注明了理由。
- 耗时（2 万文件的 `perf-fixtures/svn-20k`，白名单 3 条、13008 个节点，带 631 处本地改动，只读）：wc.db 71–237 ms，
  `svn status` 1075–1752 ms。没有退回。计划的「0.2–0.5 s」估算成立，现场仍以装机后的 perf 日志为准。

### Task 2.3 接入

- `still_valid` 在 `bypass_scan_cache` 里先调 `node_statuses`，`Err` 时记一行日志、照原样 `with_scan_cache` +
  `enumerate_wcs` + `read_node_status`。位置、锁、「读此刻」都没变。
- `svn_follow_scan_budget` 的「自动跟进只该扫两遍」改成一遍，并断言有一条 `wc.db node status` 记录。
- 另加一条端到端：注入 `NodeStatusRefused` 与不注入各跟进一次，都 Done，跟进后判定 InSync。

### Task 2.4 独立 review（opus subagent，只读；另在自己的临时仓库里实测了几种形态）

没有阻断。逐条：

| 条 | 级别 | 结论 | 处理 |
|---|---|---|---|
| 1 | 应修 | 等价测试只有「单条白名单、单元在工作副本根下一层」一种路径形状，拼路径、去重、递归的分支没测到 | 补 `whitelist_shapes_and_nested_externals_read_the_same`：多条、重叠（两种顺序）、单个文件、单元就是 external 根、external 里套 external（递归两层）、仓库根在工作副本根底下 |
| 2 | 应修 | 实测表里 not-present、excluded、目录被同名文件挡住、`rm --keep-local` 没有等价测试 | 补 `not_present_excluded_obstructed_and_kept_local_read_the_same`，先断言 svn 那条路真的是这几种 item |
| 3 | 可选 | 注入退回那一轮没证明真的退回了 | 在同一线程上先断言 `node_statuses` 返回「测试注入」 |
| 4 | 可选 | 记一条：新增后又从磁盘删掉的文件，svn 报 missing、rev -1，wc.db 推成 added | 见下 |
| 5 | 可选 | EXTERNALS 里 kind 不是 dir 的一律归「file external」 | 分成 `file` 与「认不出的 kind」两类 |
| 6 | 可选 | 非 Windows 上 `.SVN` 是普通条目 | 只在 Windows 上忽略大小写 |
| 7 | 可选 | 进度表 2.4 | 已更新 |

- **计划没写的坑**（review 实测）：新增（`svn add`）后又从磁盘删掉的文件，svn 报 `item="missing"`、`revision="-1"`，wc.db
  推成 added。两边 `node_rev` 都是 None：`judge` 里都是 local_only、都不进外部新增的候选，`compute_map` 里都等同找不到。
  调用方看不出差别，只是投影对不上，所以等价测试没收这个形态。以后要加它，投影里把「missing 且没有 revision」记成
  added，不要去改推导。本文件前面「两处都不区分 normal / modified / missing」指的是带 revision 的节点。
- review 另确认（实测）：文件被目录挡住只列文件本身；external 落在未版本控制的中间目录下时，svn 那条路在 `enumerate_wcs`
  就报错，录制本来过不去；在 not-present 上重新 add 会落到「几层叠在一起」退回。
