# 更新少弹框 实现日志

计划：`2026-12-06-update-fewer-dialogs.md`。设计：`docs/superpowers/specs/2026-12-05-update-fewer-dialogs-design.md`。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 0 fixture 实测 | 完成（第 3 项在 Task 1 里做） | 本文件 Task 0 节 | scratchpad 临时仓库，SlikSvn 1.14.2 |
| 1 A1 放行规则 | 完成 | `svn_conflict.rs`（`stops_update`、`touches_whitelist`、`describe_groups`）、`svn_sync_in.rs`、`svn_sync_check.rs`、`tests/svn_sync_in.rs` | `cargo test --lib svn_conflict` 4 过；`--test svn_sync_in` 117 过；`--test svn_conflict` 12 过；`--test svn_sync_check` 35 过；fmt、clippy 干净 |
| 2 A2 树冲突说明 | 完成 | `svn_xml.rs`（`TreeConflictDetail`、`parse_info_tree_conflicts`）、`svn_conflict.rs::list_conflicts`、`svnConflicts.ts`（`treeNote`、文案）、`SvnConflictsDialog.tsx`、layout harness | `--test svn_xml` 过；`--test svn_conflict` 13 过；vitest 冲突列表 33 过；`pnpm build` 过 |
| 3 A3 去掉确认清单 | 完成（真实窗口验证并到 Task 5） | `svn_sync_check.rs`（删 `outside_changes`）、`svn_sync_in.rs`（删 `confirmed_outside`、unseen 复核、`sync_in_needs_reconfirm`）、10 个 Rust 测试文件、`svnSyncIn.ts`、`svnSyncFlow.ts`（删重新预览循环）、vitest、layout harness | `--test svn_sync_in` 117、`svn_sync_check` 30、`svn_backend` 36、`svn_sync_out` 52、`svn_sync_out_check` 18、`svn_respect` 11、`svn_baseline_guard` 14、`file_history_svn` 34、`catch_up_network_budget` 1 全过；fmt、clippy 干净；`pnpm build` 过；`pnpm test` 2270 过 |
| 4 B 恢复框 | 完成（真实窗口验证并到 Task 5） | `syncRecovery.ts`（`stoppedOnConflicts`、`continueFailure`、模型加 `conflicts` 与 `lastFailure.open`）、`SyncRecoveryDialog.tsx`（三层、`loadConflicts`、获焦重读）、`svnSyncFlow.ts`（停住不叠冲突列表）、`RepoTab.tsx`、`styles.css`、`svnConflicts.ts`（导出 `kindOf`）、layout 场景 | vitest `syncRecovery` 19、`SyncRecoveryDialog` 11、`svnSyncFlow` 130 过；`pnpm build` 过；`pnpm test` 2286 过；`pnpm test:layout` 266 过 |
| 4b B2 改动提醒 | 完成（真实窗口验证并到 Task 5） | `svn_sync_in.rs`（`edited_while_stranded`、`stranded_edits`、`split_stranded`）、`commands/svn_sync.rs`、`lib.rs`、`repoStore.ts`、`useStrandedEdits.ts`、`syncRecovery.ts`（`StrandedEdits`、`nextStrandedEdits`、`describeStrandedEdits`）、`SyncRecoveryDialog.tsx`、`RepoTab.tsx`、layout 场景 | `--test svn_sync_in` 121、lib `conflicted_paths` 1 过；clippy 干净；vitest 相关 51 过，`pnpm test` 2297 过；`pnpm build` 过；`pnpm test:layout` 266 过 |
| 5 验证与 review | 完成 | 真实窗口 E2E 修出的三处（见 Task 5 节）；`tests/layout/dialogs.layout.ts` 滚轮落点 | `cargo fmt --check`、`cargo clippy --all-targets` 干净；130 个集成测试二进制逐个跑共 2462 过，lib 257 过；`pnpm build` 过，`pnpm test` 2300 过，`pnpm test:layout` 266 过；`pnpm tauri dev` 真实窗口走通全流程 |

## Task 0

### 计划没写的坑 / git 与 svn 的真实行为

实测环境：scratchpad 下 `svnadmin create` 的临时仓库，wc1 / wc2 两个检出，`svn update --accept postpone --non-interactive`。

- **树冲突在 `svn info --xml` 里不是 `<conflict type="tree">`**，而是独立的 `<tree-conflict>` 元素，挂在 `<entry>` 下，属性 `operation` / `action` / `reason` / `kind` / `victim`，子元素 `<version side="source-left|source-right" kind revision path-in-repos>`。现有 `parse_info_conflicts` 只认 `<conflict>`，所以树冲突条目解析出空清单，要新写。
- 观察到的组合（`reason` 是本地、`action` 是服务器）：

  | 场景 | `svn status` 原话 | reason | action | 本地内容 |
  |---|---|---|---|---|
  | 本地改 + 服务器删文件 | local file edit, incoming file delete or move upon update | `edit` | `delete` | 还在，`A +` |
  | 本地改目录里的文件 + 服务器删目录 | local dir edit, incoming dir delete or move upon update | `edit` | `delete`（`kind="dir"`） | 还在，`A +`，里面 `M +` |
  | 本地改 + 服务器删了又加（替换） | local file edit, incoming replace with file upon update | `edit` | `replace` | 还在，`R +` |
  | 未加入 SVN + 服务器新增 | local file unversioned, incoming file add upon update | `unversioned` | `add` | 还在，schedule `delete` |
  | 本地 `svn rm` + 服务器改 | local file delete, incoming file edit upon update | `delete` | `edit` | （本地已删） |
  | 本地直接删文件（丢失）+ 服务器改 | 无冲突，svn 把文件恢复成新版 | — | — | — |
  | 本地删目录（丢失）+ 服务器删目录 | 无冲突（Restored 后再删） | — | — | — |

- **`svn update` 不丢本地改动**（设计 §5.3 删除清单的依据）：自动合并（`G`，两边改动都在）、文本冲突（`.mine` / `.r1` / `.r3`，磁盘带标记）、二进制冲突（磁盘是本地那份，`.r1` / `.r3` 旁放）、属性冲突（`.prej`，本地值保留）、上表四种树冲突，本地内容全部还在。
- **冲突还在时再跑 update**：`Skipped 'Art\c.txt' -- Node remains in conflict`，`Summary of conflicts: Skipped paths: 1`，**退出码 0**。所以旧记录（停在 `sync_in_update_conflict`）升级后点「继续」：S5 退出码 0 → 读冲突 → 按新规则分类，设计 §7 的兼容说法成立。

### Task 0 第 3 项：白名单内非 W 文件的树冲突放不放行（未决 1 定案：不放）

临时把规则改成「只有 git 管的才卡」，在 `hybrid_with_colleague`（白名单 `Code/`、扩展名 `.cs`）里对 `Code/x.psd` 造四种树冲突，跑一次 `run_sync_in`：

| 形状 | 结果 |
|---|---|
| 本地改 + 服务器删 | `Done`，`check_sync` 为 `InSync`，下次预览按冲突拒绝 |
| 未加入 SVN + 服务器新增 | 同上 |
| 本地 `svn rm` + 服务器改 | 同上 |
| **本地改 + 服务器替换（`R +`）** | **S6–S7 报 `svn_dirty_replaced_with_history`，记录留着（下次预览 `sync_in_unfinished`），停在基线上** |

替换这一种会把用户卡在记录上，所以白名单内照旧停下，设计 §5.1 表格不变。白名单外的同一形状另写了正式测试（`a_replaced_file_outside_the_whitelist_lets_the_update_finish`），确认录基线碰不到它。

## Task 1

### 偏离计划

- `touches_whitelist` 放在 `svn_conflict.rs` 里、`pub(crate)`，单测写在模块内（`#[cfg(test)]`），没有放到集成测试：它是纯函数，集成测试要把它变成 `pub`。
- `describe_groups` 从两组改成三组：卡住更新的（按实际种类说，不再三类并列）、白名单外的树冲突 / 目录冲突（去 TortoiseSVN）、jkk 里能解决的。计划只写了「按 `stops_update` 分组」。第二组的文案不写「不影响更新」：同一个函数也给「下次更新前的检查」用，那时任何冲突都拦。

### 计划的错误

- 计划说改写 `a_tree_conflict_rolls_back`、`a_tree_conflict_keeps_the_record_when_git_files_were_updated` 两条；实际还有 4 条用「白名单外目录 `Art` 上的属性冲突」制造停住的用例（`a_property_conflict_on_a_directory_still_rolls_back` 与 `a_rollback_blocked_by_a_server_added_file` 的 3 个调用者）。按新规则它们会照常做完，全部改用工作副本根 `.` 上的属性冲突（白名单的上级，顺带覆盖「上级目录」这条规则）。

### 计划没写的坑

- 不能用白名单目录本身的属性冲突造「停住」：本地改 `Code` 的属性，S4（`dirty_w_files`）先把它当成「基线记的内容不对」拦下（`sync_in_baseline_stale`），走不到 update。白名单目录本身的冲突用「服务器删掉整个 `Code`、本地改过里面的非 W 文件」造（`a_tree_conflict_on_the_whitelist_root_itself_stops_the_update`）。（2026-12-22 起不再成立：目录上的纯属性修改不算「基线记的内容不对」，S4 放过，属性冲突由 S5 之后的冲突判定接住并回退；文件的属性修改照旧拦。）

### 为什么这么改是安全的

- 放行的条件是「不是 W-file，且不碰白名单」。S6–S7 只录白名单（`run_preflight` / `record_mixed`），白名单外的节点不进 nodeRevs、不进基线树；实测四种形状（改 + 删、目录改 + 删、改 + 替换、未加入 + 新增）和目录属性冲突都照常做完、`check_sync` 为 `InSync`。
- 判定偏向停下：不区分大小写、等于根也算、上级也算、工作副本根 `.` 也算。误判只会让更新停下（现状），不会多放行。
- 放行后冲突留在工作副本里，下次「更新」的前置检查（`sync_in_svn_conflicted`）照旧拦下，`the_next_update_is_refused_until_the_conflict_is_resolved` 不变。

## Task 2

### 偏离计划

- 列表开头没有写设计 §5.2 的「更新已经做完。……」：冲突列表由 `offerSvnConflicts()` 在更新做完、前置检查拒绝、交付冲突等多处弹出，它不知道是哪一种。改成不分场合都对的说法：只剩要去 TortoiseSVN 的时候写「下面 N 处冲突要在 TortoiseSVN 里处理，处理之前不能再『更新』。」；有能在 jkk 里解决的时候沿用原句。两种都去掉了「或交付」。更新做完本身不弹通知（`describeSyncOutcome` 对 `done` 返回 null），所以用户看到的就是确认框 + 这一个列表。
- 树冲突说明在 Rust 侧是「尽力而为」：`svn info` 读失败只记日志、这一行不写说明，列表照常给。原来的 `read_info_conflicts` 失败会让整张列表报错，树冲突说明只是文字，不值得让列表打不开。
- 「其他」组合的兜底文案拼成 svn 自己的句式（`local file moved-away, incoming file edit upon update`）：`svn info --xml` 不给那句人话，`svn status` 里的人话就是按这几个属性拼的。

### 计划没写的坑

- 树冲突在 `svn info --xml` 里是 `<entry>` 下单独的 `<tree-conflict>`，现有 `parse_info_conflicts` 只认 `<conflict>`，读不到。新写了 `parse_info_tree_conflicts`，测试输入用 Task 0 抓到的真实 XML（属性顺序每次不同、CRLF）。

### 为什么这么改是安全的

- 只加只读的 `svn info --xml` 与文案；`resolvable`、解决按钮、`current_conflict` 的拒绝逻辑都没动。

## Task 3

### 偏离计划

- `sync_in_needs_reconfirm` 那条测试没有直接删，改写成「确认之后才被碰到的美术文件不用再确认」，断言更新照常做完（`Done { new_rev: 2 }`、没有记录、没有 stash）。删掉的话，「锁内复核不再拦它」这个新行为就没有测试守着。
- `svn_sync_check.rs` 里只测清单内容的 6 条测试删了，测更新行为的留着、只去掉清单断言。另加 `a_local_change_git_does_not_manage_needs_no_confirmation_and_is_not_lost`：没有清单、不用确认，但 `update_to_head` 之后本地那份还在（`Art/x.psd.mine` 是本地内容）。这条是设计 §5.3「svn update 不丢本地改动」的回归测试。
- 交付（sync_out）同名的 `outside_changes` / `confirmed_outside` / `sync_out_needs_reconfirm` / `PREVIEW_REFRESHED_NOTE` 都没动，`needsFreshPreview` 只剩交付那一个码。

### 计划没写的坑

- `SyncInExpect` 没有 `deny_unknown_fields`，旧前端多传 `confirmedOutside` 照常反序列化。`svn_backend.rs` 的 IPC 形状测试保留那个字段做输入，在库内测试 `an_old_frontend_sending_confirmed_outside_is_still_accepted` 里也守着。
- `tests/svn_sync_in.rs` 原来有 3 个测试断言 `e.confirmed_outside == [...]` 其实在确认「清单里有它」，删断言后这些测试仍然测更新结果（冲突留在工作副本里），没有变空。

### 为什么这么改是安全的

- 删的是提示与一次确认，不是保护：svn update 本身不覆盖本地改动（Task 0 实测，冲突时留 `.mine`），白名单外的冲突 Task 1 起不再卡住更新，更新完弹冲突列表。
- 锁内复核里分支名、HEAD、基线 OID 三项照旧比对（`verify_expect`），只去掉了清单那一项。

## Task 4

### 偏离计划

- 读冲突的三种结果用一个类型表示（`RecoveryConflicts`：数组 / `'failed'` / `null`）。读失败时详情自动展开、下一步指向详情：清单这时只在原文里，折着就等于看不到。还没读到时详情也折叠：清单马上就到，先展开再收起会闪。
- 「同一时间只跑一个」的做法：跑着的时候又来一次，不另起，等这一轮跑完再补跑一轮，两个调用拿到的都是补跑的结果。只丢掉重复请求的话，用户在第一轮开始之后才在 TortoiseSVN 里点完，切回来看到的会是旧清单。
- 「继续」失败要不要重读冲突，按**这次的错误码**判断，不按框上记录的上次原因：上次是文件被占、这次撞上冲突时，`unfinished` 还没刷新。
- 停住时不叠冲突列表的规则同样用在「继续」失败：还停着就只抛回给恢复框；已经回到分支上（恢复框会撤掉）才报顶部错误条并弹列表，顺序改成先报错再弹（原来先弹）。
- `tests/layout` 的 `confirm-long-error` 原来用「更新」确认框，靠 Task 3 删掉的那 20 个文件撑长正文，删掉后「内容确实超长」那一条失败。改成「丢弃几百个文件、执行失败」，是现有的真实形态。没有另加一个短正文的「更新」失败场景：每个场景都要求内容超长，短正文的场景量不到新东西。

### 计划没写的坑

- `toErrorMessage` 会在原文前加 `[错误码]`，`continueFailure` 退回原文时沿用它，与原来框里显示的一样。
- 详情的开合由 state 管、关着时正文不渲染，理由同 `FollowReportDialog`：`useFocusTrap` 会挑中关着的 `<details>` 里的东西，Tab 卡住。

### 为什么这么改是安全的

- 只改显示和弹哪个框：「继续」「放弃」调用的命令、记录、撤框条件（`needsRecovery`）都没变。
- 冲突读不到时退回原来的样子（原文展开），按钮照样能点；jkk 里能解决的冲突在「继续」走完后照常弹列表（`offerAfterOutcome('done')`）。

## Task 4b

### 偏离计划

- 只剩还在冲突中的 W-file、没有别的被改过时，「继续」报 `sync_in_update_conflict` 而不是新码：恢复框据此列出冲突、错误只说还有几处，与停住时同一个样子。
- 新命令在三种情况下返回空：不是恢复框的现场、同步锁被持有（「继续」正在跑）、工作副本留着 svn 写锁。最后一种计划没写：写锁没清时被占目录里所有被换的文件都显示 `M`（2026-11-30 事故），报出来全是误报。
- 前端的查询放进 `useStrandedEdits` 钩子（RepoTab 里只剩一行），为了能单测「有改动 / 没改动 / 命令失败 / 别的仓库的事件 / 框撤掉」。命令失败时保留上一次的提醒：一次读失败（撞上 TortoiseSVN 的写锁）不代表那个程序停了。
- 提醒放在标题和下一步那句之后、冲突清单之前，不在标题上面：标题是框的名字（`aria-label`），压在一段红字下面读不出这是哪个框。
- 时刻记第一次发现的那一刻，清单变长不重置；清单空了收起，再出现重新计时。

### 计划的错误

- 「`fresh = false` 时 S4 不干净 → 不回退」之外，`on_stale_baseline` 的 `fresh` 参数随之没用了（只剩 `fresh = true` 一条路），改成固定 `Disk::GitOnly`。

### 计划没写的坑

- 冲突中的 W-file 在 fixture 里造不出来：S4 保证 update 前 W-file 全部干净，干净的文件 update 不会冲突。所以「排除冲突路径」用库内单元测试测分组（`conflicted_paths_are_not_reported_as_edited_while_stranded`），集成测试覆盖改了文件、没改、Revert 后走完、不是恢复框现场四种。
- 解决冲突时在 TortoiseSVN 里选了保留本地的 W-file 不再是冲突、而是 `M`，会被报成「被别的程序改过」。日志里不记停住时的冲突路径（计划取舍：journal 字段不变），文案里加了一句「解决冲突时选了保留本地的文件也在这里，处理方法相同」。
- 实现时一度用 Write 新建 `src/engine/singleFlight.ts`，覆盖了已有的同名文件（`createSingleFlight`）和它的测试；提交前发现，已用 `git restore` 恢复，改用已有的 `createSingleFlight`。

### 为什么这么改是安全的

- `fresh = false` 时原来那一路（`rolled_back` → `back_to_orig`）第一步就是同一个 `dirty_w_files`，必然失败，不会动任何文件；改成直接报错同样什么都不动，记录原样留着。`kept_server` 非空（放弃没走完）时「继续」在入口就拒绝，走不到这里。
- 新命令只读，不拿同步锁；同步进行中返回空，不和「继续」抢 wc.db。

## Task 5

### 真实窗口 E2E（2026-12-06）

`scripts/e2e-svn-fixture.ps1` 建临时仓库，`pnpm tauri dev --config` 换 identifier 隔离，核对 `app.exe` 在本 worktree 的 `target\debug` 下；经 CDP 驱动。走的路径：

1. 白名单 `Code/`、`.cs` 初始化混合仓库；同事删掉 `Code/Art.psd`（本地改过）并改 `Code/A.cs`，本地还有一个 W-file WIP。
2. 「更新」确认框：只有一段说明和暂存提示，没有文件清单，按钮不是红色。
3. 点「更新」：停在树冲突上，**只出现一个框**，冲突列在第 1 层并带两边各做了什么，详情折叠。
4. 框开着时外部改 `Code/A.cs`：几秒内出现红字提醒（`svn_sync_stranded_edits` 经 `repo-changed` 触发）。
5. 点「继续」：报 `sync_in_edited_while_stranded`，给复制、Revert、继续三步，不再出现「体检基线」。
6. `svn revert Code/A.cs` + `svn resolve --accept working Code/Art.psd`，窗口获焦：红字和冲突清单都收起。
7. 点「继续」：回到 `work`，r3，WIP 放回，stash 和记录都清掉。

`svn_sync_stranded_edits` 带错参数名（`repoPath`）时报 `missing required key path`：命令已注册，参数名前后端一致。

### 计划没写的坑（E2E 暴露、已修）

- **第 5 步之后冲突清单消失了。**「继续」失败后记录里的错误码换成 `sync_in_edited_while_stranded`，恢复框按错误码判断「是否停在冲突上」，就不读冲突了，可树冲突还在、照样卡住更新。改为不论错误码都读冲突；不是冲突停住时，下一步那句后面补「下面 N 处冲突也要先在 TortoiseSVN 里处理」。`continueFailure` 也不再先判断错误码才重读。
- **同一段原文出现两遍。**「继续」失败后按钮条上方的错误和展开的「详情」是同一段话。框里正显示这次的错误时，详情折起来。
- **文案「分支和stash 里你未提交的改动都没动」** 读不通（英文前缺空格、主语糊在一起），改为「记录已保留，分支没动，未提交的改动还在 stash 里。」

### 计划的错误

- `pnpm test:layout` 的「滚轮滚得动」把鼠标固定放在框高 1/3 处。恢复框「继续」失败后详情折起，正文不再超长，长的是按钮条上方的错误（它本身有 `max-height: 30vh` 的滚动区），鼠标落在正文上滚不动。改成放在超出最多的滚动区上；「内容确实超长」那条断言（`scrollers > 0`）不变。

### 独立 review（opus 子 agent，2026-12-06）

没有高危问题。逐条处理：

| 条目 | 级别 | 处理 |
|---|---|---|
| M1 恢复框自己的 `svn status` 让「继续」报 `sync_in_svn_busy` | 中 | 已修。`refuse_live_svn` 只排除 jkk 的 PID，jkk 起的 `svn.exe` 子进程会被当成「别的 SVN 操作」。恢复框的两个只读命令（`svn_update_conflicts`、`svn_sync_stranded_edits`）活着期间计数（`RecoveryRead`），`refuse_live_svn` 先等计数归零、最多 30 秒，等不到照常往下查（最坏是原来的行为）。单测 `continue_waits_for_the_recovery_dialogs_own_reads_but_not_forever`。没有改成按子进程 PID 排除：要改所有 svn 调用共用的进程封装，影响面大；jkk 其他的 svn 读（获焦体检等）撞上「继续」是本分支之前就有的风险，未改 |
| M2 「放弃」走了一半时误报「别的程序改了」 | 中 | 已修。`stranded_edits` 在 `kept_server` 非空或 `rolling_back` 时返回空。集成测试 `nothing_is_reported_while_an_abort_is_half_done_or_a_sync_is_running` |
| L1 压完 stash、S3 之前退出后「继续」被说成「停住期间被改」 | 低 | 已修，不只是改文案：记下进来时 HEAD 在不在基线上，不在（本进程刚做的 S3）就和一路走来一样按基线过期回退。集成测试 `continue_after_a_crash_before_s3_still_reports_a_stale_baseline` |
| L2 spec §5.3 要求记录偏离 2026-09-12 §7.2 规则 5 | 低 | 补在下面 |
| L3 同步锁被持有时返回空没有测试；每次 `repo-changed` 都记一条 warn | 低 | 锁的情况并进 M2 那条测试；svn 写锁那条没测（fixture 造不出不被 Clean up 清掉的写锁）。`dirty_w_files` 拆出不记日志的 `dirty_w_entries` 给 `stranded_edits` 用 |
| L4 切回来后「还有 N 处冲突没处理」与「都处理好了」并存；「hh:mm:ss 起」其实是发现的时刻 | 低 | 已修：获焦时收起上一次的错误（组件测试）；文案改成「jkk 在 hh:mm:ss 发现……」。第三点（冲突清单引言没提「交付」）未核实交付对 W-file 冲突的行为，未改 |
| L5 白名单根本身的树冲突只断言消息含 `Code` | 低 | 已修：断言卡住更新的冲突恰好是 `["Code"]` |

### 偏离计划（补记，review L2）

- Task 3 去掉确认清单，是有意偏离设计 2026-09-12 §7.2 第 5 条（「非空时必须由用户确认」）。理由见设计 2026-12-05 §5.3：`svn update` 不会丢本地改动（文本自动合并或冲突留 `.mine`，二进制冲突保留本地，本地改过、服务器删除或替换变成树冲突、本地文件留着），TortoiseSVN 更新也从不为此确认；清单唯一的作用是预告「可能要去 TortoiseSVN」，Task 1 之后白名单外的冲突不再卡住更新，预告就没必要了。依据是 Task 0 第 5 项的 fixture 实测。