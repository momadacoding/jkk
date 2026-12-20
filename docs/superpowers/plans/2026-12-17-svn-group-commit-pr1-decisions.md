# 按组提交到 SVN（PR1）实现日志

计划：`2026-12-17-svn-group-commit-pr1.md`；设计：`../specs/2026-12-17-svn-group-commit-design.md`。
按 AGENTS.md §2.1：进度总账每完成一个 Task 立即更新；决策条目覆盖「偏离计划」「计划的错误」「计划没写的坑」「为什么这么改是安全的」四类。

## 进度总账

| Task | 内容 | 状态 | 产出文件 | 验证 |
|---|---|---|---|---|
| T0 | 实测 | 完成 | `src-tauri/tests/svn_group_commit_probe.rs`；`src-tauri/src/attention.rs`（Linux 编译） | `cargo test --test svn_group_commit_probe` 8/8；基线 `svn_follow_hooks` 57/57；`cargo fmt --check` 过；`cargo clippy --lib --test svn_group_commit_probe` 无告警 |
| T1 | 候选提交与 T / F | 完成 | `src-tauri/src/engine/svn_group_commit.rs`；`src-tauri/tests/svn_group_commit.rs` | 14 个用例通过 |
| T2 | 预检 | 完成 | 同上 + `svn_xml::parse_out_of_date`、`commands/svn_sync.rs` 两个只读命令 | `svn_group_commit` 31/31（另有 1 个 Windows 专用）；`out_of_date` 单测 2/2；`commands_are_async` 过；fmt、clippy（lib + 本计划测试）无告警 |
| T3 | 提交流程 G1–G5、恢复 | 完成 | `svn_group_commit.rs`（提交、恢复）；新建 `svn_group_record.rs`；`svn_journal.rs`（flow、三个 phase、`GroupJournal`）；`svn_xml::parse_revprop_revs`；`blob_export::filtered_bytes`；`svn_restore_local_only::disk_hashes` 改 `pub(crate)`；`svn_sync_in::take_over` 加 `GroupCommit` 分支；`commands/svn_sync.rs` 两个写命令 | `svn_group_commit` 51/51；`svn_journal` 18/18；`svn_group_commit_probe` 8/8；`svn_follow_hooks` 57/57；`svn_restore_local_only` 19/19；`commands_are_async` 过；`svn_xml` 单测 6/6；fmt 过；clippy（lib + 本计划测试 + `svn_journal`）无告警。另跑 `svn_sync_in` / `svn_sync_out` / `svn_follow` / `external_diff`，失败 8 个，逐个看过都是本容器的环境问题，见 Task 3 一节 |
| T3b | 跟进读按组提交记录（Task 0 新增） | 完成 | `svn_follow.rs`（`group_record_sources`、`supersede_plan` 的 `only`、`finish` 里清记录）；新建 `src-tauri/tests/svn_group_commit_follow.rs` | `svn_group_commit_follow` 8/8；`svn_follow_hooks` 57/57；`svn_group_commit` 51/51；`svn_follow` 146/150，失败的 4 个都是本容器的环境问题（Task 3 一节的 3 个，加 `stat_refresh_after_the_lock_was_deleted_does_not_look_like_a_rename`，见下）；fmt 过；clippy（lib + 本计划测试）无告警 |
| T4 | 其他流程对 `GroupCommit` journal 的处理 | 完成 | `svn_group_commit::unfinished_for`；`svn_sync_check`、`svn_sync_in`、`svn_sync_out`（含 `wrong_flow`）、`svn_sync_out_check`、`svn_follow`（跟进、手动跟进、`resume_follow`）、`commands/svn.rs::refuse_while_unfinished` | `other_flows_refuse_a_group_commit_journal`（11 个入口）过；变异检查失败后改回；`svn_group_commit` 51/51、`svn_group_commit_follow` 8/8、`svn_journal` 18/18、`svn_follow_hooks` 57/57、`svn_restore_local_only` 19/19；`svn_sync_in` / `svn_sync_out` / `svn_follow` 只剩 Task 3 一节列的环境失败；fmt 过；clippy（lib + 本计划测试）无告警 |
| T5 | 前端纯逻辑 | 完成 | `src/engine/svnGroupCommit.ts`；`svnJournal.ts`（`group_commit` flow、三个 phase、「恢复」）；`svnSync.ts`（`groupCommitContinue`）；`commitActions.ts`（右键入口） | `svnGroupCommit.test.ts` 43、`svnJournal.test.ts` +6、`commitActions.test.ts` +3 过 |
| T6 | store 与弹框 | 完成（实机未验） | `repoStore.ts` 四个 invoke；`GroupCommitDialog.tsx`；`svnGroupCommitFlow.ts`；`RepoTab.tsx`、`Toolbar.tsx`、`BaselineBanner.tsx`、`svnFlowShared.ts`、`styles.css`；布局场景 3 个；`tests/svn_group_commit.rs::json_shapes_match_the_frontend_types` | `pnpm build` 过；`pnpm test` 136 文件 / 2619 过；布局测试有头 Chromium（本机无 Edge）309 过；组件 16、流程 11、工具栏 +3、横幅 +1；三处变异检查失败后改回；`pnpm tauri dev` 未跑（容器里没有桌面，留给 Windows 实机） |
| T7 | 收尾、实机、独立 review | 完成（Windows 实机未验） | 独立 review 13 条的修复（见 Task 7 一节）：`svn_group_commit.rs`、`svn_xml.rs`、`svnGroupCommit.ts`、`GroupCommitDialog.tsx`、`svnGroupCommitFlow.ts`、`svnJournal.ts`；新用例 4 个（Rust）+ 前端若干；README「SVN 按组提交」；spec 的 §11.1 清理 | `pnpm build` 过；`pnpm test` 136 文件 / 2626 过；布局测试有头 Chromium 309 过；`cargo fmt --check` 过；clippy（lib + 本计划测试）无告警；`svn_group_commit` 56/56、`svn_group_commit_follow` 8/8、`svn_group_commit_probe` 8/8、`svn_journal` 18/18、`svn_follow_hooks` 57/57、`svn_restore_local_only` 19/19、`commands_are_async` 过、lib `svn_xml` 6/6；三条新回归用例变异检查失败后改回。其余全部集成测试（除 `svn_recheck_wcdb`）跑过：57 个失败，逐个与基点 `c3b18f9`（只补了 Linux 编译的 `attention.rs`）同一批测试对比，56 个基点上同样失败（锁在非 Windows 上永远判空闲、非 ASCII 路径、merge-tree 会话等环境问题），剩下 1 个（`stat_refresh_after_the_lock_was_deleted_does_not_look_like_a_rename`，Task 3b 已记）在基点上重跑 3 次也失败 2 次。lib 测试在本容器卡在 `git_cli::line_session_tests`（不是本分支改的），只跑了 `svn_xml` |
| T7b | 第二轮独立 review（`/code-review high`） | 完成（Windows 实机未验） | `svn_group_commit.rs`（恢复前看写锁、新结局 `Waiting`、`ignored` 不算基线落后、原始字节钉成 ref、`refuse_while_files_at_target`）；`vcs/svn.rs` 七个写方法挂守卫；`svnGroupCommit.ts`（`waiting`）；新用例 8 个（Rust）+ 前端 3 个 | `svn_group_commit` 64/64、`svn_group_commit_follow` 8/8、`svn_group_commit_probe` 8/8、`svn_journal` 18/18、`svn_write_guard` 9/9、`svn_backend` 37/37、`vcs_backend` 21/21、`svn_follow_hooks` 57/57、`svn_restore_local_only` 19/19、`commands_are_async` 过；fmt 过；clippy（lib + 上述测试，`-D warnings`）无告警；`pnpm build` 过；`pnpm test` 136 文件 / 2629 过；四处修复各做变异检查，去掉修复后对应用例失败 |

## 决策条目

### 写计划时（2026-12-17）

- **偏离设计**：spec §4.2 第 4 步写「对不上时先自动跟进」。计划改为预检保持只读，返回 `BaselineBehind`，由前端调用现有的 `svn_follow` 后重跑预检。原因：预检是只读命令，不能顺带移动分支；跟进可能冲突，冲突框只有前端能弹。用户看到的效果相同（点 `先跟进` 一次）。
- **偏离设计**：spec §4.3 G5「触发一次自动跟进」改为前端在 `svn_group_commit` 返回后调 `svn_follow`（不是 `svn_follow_auto`）。原因：`svn_follow_auto` 受设置开关控制，关掉时会跳过；按组提交是用户主动操作，跟进必须发生。
- **计划没写的坑（预先记下）**：现有 `svn_sync_out::wrong_flow` 等处的 `_ =>` 分支文案是「更新流程」，新 flow 不加分支会落进去给出错误指引。计划 Task 4 专门处理。
- **为什么安全（设计层面）**：见 spec §8。实现层面的论证在各 Task 完成时补。

### Task 0（2026-12-17，Linux 容器：git 2.43.0、svn 1.14.3）

实测环境与用户机器（Windows、更新的 git）不同：Windows 路径与 git 版本差异要在用户机器上补测（Task 7）。

- **计划没写的坑（阻断级）：用 TortoiseSVN 式事件交给跟进，会丢 U 的改动。** 顺序 S1 → U1 → S2、U1 与 S2 改相邻行、
  钩子健康并写了 Pre / Post 事件时，跟进 `Done`，把 S1、U1、S2 **三个都**换成 SVN 版本并丢掉，分支上没有了 U1 的改动
  （只剩磁盘上有）。原因：`supersede_safe` 在三方合并有冲突时「按 SVN 版本是最终版放行」（F2 ① 的前提），按组提交恰好
  违反这个前提：U 的改动故意不在 SVN 上。同样形状没有钩子时停在冲突框，「用磁盘上的内容跟进」不可用（三个提交改过它）：
  安全，但用户卡住。不相邻时两种都 `Done` 且正确（U1 留下、S 丢掉、末端树 == 提交前 HEAD）。
- **偏离计划 / 设计（由上一条决定）**：按组提交**不写** TortoiseSVN 事件，也不加 `TsvnEvent.source` 字段（spec §4.3 G3 / G5、
  §4.5 第 1 条作废）。改为写自己的记录 `{opid, rev, paths = F, head = 提交时的 HEAD, commits = S}`，跟进不论钩子是否健康都读：
  - 加一路 F2 ① 线索（`head` 与当前分支的公共祖先，路径 = F 里这次跟进带进来、且新基线里不早于 rev 的那些）；
  - F 的路径上，**不在 S 里、且改过这条路径**的提交一律按「没通过」处理（不换，之后的提交在这条路径上也被挡），覆盖其他所有线索
    （快照、钩子事件、整条换）。提交 OID 在两次之间被改写过（标仅本地等）时它不在 S 里，于是照常重放：方向安全。
  - 新增计划 Task 3b 实现，用例：本文件 Step 2 的相邻情形在有钩子、无钩子两种下都 `Done`，分支只剩 U1，末端树 == 提交前 HEAD。
- **实测结论**：
  - Step 1（一组一段、另一组另一段）：有钩子 + 事件、无钩子（作者是我）两种，跟进都 `Done`，分支只剩另一组，末端树 == 提交前 HEAD，
    磁盘不动。
  - Step 3：`svn info --xml` 的 `<entry revision>` 就是逐文件的工作副本 revision，混合时各不相同，可直接与 `BaseMap::rev_of` 比。
    `svn status -u --xml --depth=empty -- <文件>`：过期文件的 `<entry>` 里有 `<repos-status item="modified">`；**不过期的文件
    `<target>` 里根本没有 `<entry>`**（不是 `item="none"`）。**XML 属性顺序不固定**（同一次输出里两个 entry 的 `path` / `revision`
    先后相反），解析必须按名字取属性。
  - Step 4：新增文件在已受控目录里：`svn add --depth=empty` 后 `svn revert --depth=empty` 只撤销登记、文件留在磁盘；在未受控的
    新目录里：只把文件当提交目标，svn 拒绝，目录必须同时作为目标（`commit_targets` 已经这样做：父目录在前）。
  - Step 5（LuaLS 耗时）：容器里没有用户项目，留待用户机器（PR3 前）。
- **计划的错误**：计划 Global Constraints 里写「`TsvnEvent` 只加可选字段」、Task 3 的 `source` 字段与「事件来源」测试，按上面作废。
- **环境（不是计划内容，记下以免误判）**：本仓库此前只在 Windows 上编译，`attention.rs` 调用只有 Windows 才有的
  `set_overlay_icon`，Linux 上整个 crate 编不过。用 `#[cfg(windows)]` 包住那一段（行为在 Windows 上不变）。这是为了能在容器里跑
  测试，不是按组提交的功能改动，PR 正文单独说明。
- **环境：Linux 上 `cargo clippy --all-targets` 本来就过不了**（与本计划无关，未改）：`tests/svn_recheck_wcdb.rs` 引用了只在 Windows
  上编译的 fixture `svn_repo_interrupted_update`（`#[cfg(windows)]`），另有 `git_remote.rs` 两处 Linux 上的 dead_code 警告。容器里
  clippy 只跑 `--lib` 加本计划的测试目标；完整的 `cargo clippy --all-targets` 留到用户的 Windows 机器上跑（Task 7）。
- **为什么安全**：Task 0 只加测试文件与一处 `cfg`；fixture 全在 `TempDir`，没碰任何真实仓库。

### Task 1–2（2026-12-17）

- **偏离计划**：`GroupFile` 的变化字段叫 `status`（`A` / `M`），不是计划里的 `change: FileChange` 枚举：与 `DeliverChange.status` 同一写法，前端少一层映射。
- **偏离计划**：`compute_target` 与 `Target` 是 `pub`（计划写 `pub(crate)`）：集成测试在 crate 外，仓库里同类函数也是这样开的。
- **偏离计划**：不复用 `svn_sync_out_check::changed_files`。它在第一个问题上就报错、文案是「交付」；按组提交要把所有问题列成阻断项一次给出，
  所以自己 `git diff --name-status`，白名单判断复用 `WScope::filter`。另加两种阻断：`OutsideWhitelist`（`git add -f` 进来的白名单外文件）、
  S 改过而 U 之后删掉的文件（HEAD 里没有，写回无从写起）并入 `Unsupported`。
- **计划没写的坑**：
  - `svn status` 不带 `-v` 时，没改过的受控文件**不出现在输出里**。查「新增文件在工作副本里是否已经受控」时漏了 `-v`，已受控的文件被当成
    未受控放行（用例 `baseline_behind_when_the_added_file_is_already_versioned` 抓到，已修）。
  - 同步锁在非 Windows 上没有跨进程语义，`svn_lock::probe` 恒为 `Free`（模块文档已写）。「持锁时拒绝」的用例因此只在 Windows 上编译
    （`#[cfg(windows)]`），容器里没跑，留到用户机器。
  - 设计 §10 用例 14（revision 相同、内容不同）没有写成 fixture：要伪造一个与工作副本 revision 相同、内容不同的基线提交，代价大。内容比对
    这条代码在每个「可以提交」的用例里都走到了（必须判成相同）；判成不同的分支没有用例覆盖，独立 review 时请留意。
- **为什么安全**：预检只读。`svn status -u` 只读服务器；所有 svn 调用经 `run_svn_targets`（空 target 不起进程）并加 `@` peg 后缀；
  `blobs_at` 空路径不起 git（空 pathspec 等于全部），路径按字面匹配（`--literal-pathspecs`）。

### Task 3（2026-12-17）

- **偏离计划：写回用写 T 之前的原始字节，不用 HEAD blob 过一遍过滤器。** journal 每个文件多记一个 `rawBlob`
  （`hash-object -w --no-filters`），G4 与恢复都写它。磁盘回到提交前的字节，一个不差（spec §8 第 6 条「回到提交前的状态」）。
- **偏离计划：G0 加一条「检出能还原磁盘」核对**（`save_raw`）：HEAD blob 按检出的过滤器还原出的字节必须与磁盘字节完全相同，
  否则报 `svn_group_checkout_mismatch`、什么都不动。理由：T 是按检出的过滤器写到磁盘的，过滤器不能往返时交上去的不是磁盘形态。
  换行规则是 `* -text`（`svn_attributes::EOL_RULE`），换行本身不会触发；会触发的是用户自己配的 `ident`、LFS、`working-tree-encoding`。
  用例 `checkout_filter_that_does_not_round_trip_is_refused_before_touching_disk` 用 `ident` 实测。
  有了这条，「原始字节」与「HEAD 过过滤器」在写回时等价；保留原始字节只是少一次过滤器调用、少一个假设。
- **偏离计划：`GroupJournal` 不记 `wc_revs`，改记 `logPath` / `logRev`，「提交发生了没有」只问服务器。** 计划写的是
  「`svn info` 看 F 的 revision 是否超过 `wc_revs`，或 `svn log` 找 opid」。工作副本 revision 变大不能证明是我们提交的：崩溃之后、
  点「恢复」之前，用户可能用 TortoiseSVN 更新过。错认成「已提交」会写出一条按组提交记录，Task 3b 的跟进据此用 SVN 版本换掉 S，
  而 SVN 里根本没有 S 的改动。所以恢复时只认两样证据：`svn commit` 自己打印的 `Committed revision N`（已写进 journal 的
  `committedRev`），或 `svn log -r HEAD:<logRev> --with-revprop mygitclient:opid -- <logPath>` 里带本次 opid 的 revision。
  `logPath` 是 F 里第一个修改的文件；F 只有新增文件时是它最近的受控祖先目录（自己 `svn add` 过、没提交的目录跳过），都没有时是 `.`。
  实测（svn 1.14.3）：对工作副本路径 `svn log -r HEAD:N` 能列出 BASE 之后的 revision，用例 `commit_whose_answer_was_lost_is_found_by_its_opid` 钉着。
- **偏离计划：结局 `Rejected` 也带 `notRestored`**；另加 `reason` 字段给前端显示。被拒时磁盘同样要写回，G3 期间同样可能被外部改过。
- **偏离计划：退出 0 但读不出 `Committed revision` 按「拿不准」处理**（不当成没提交）。不该发生，发生了也不能撤登记。
- **偏离计划：`svn commit` 前没有「拿不准」时立即用 revprop 查证。** 运行中拿不准多半是网络断了，立刻查也查不到；journal 留着
  （`commitUnknown`），磁盘照样写回，横幅「恢复」再查。用例 `unknown_result_keeps_the_journal_until_the_server_answers`：
  仓库搬走时两次恢复都是 `Unknown`、journal 留着；搬回来后恢复查到没有这次提交，撤销、删 journal。
- **计划的错误**：计划用例名 `crash_after_commit_writes_post_event_on_resume`、`no_tortoise_events_are_written` 还是事件的说法。
  实际名 `crash_after_commit_writes_the_record_on_resume`、`record_is_written_with_s_and_f_and_no_tortoise_events`。
- **计划的错误**：计划用例 `no_svn_process_when_target_list_is_empty` 写「绕过预检直接喂空 F」。实际做不到绕过：锁内重算预检后
  空 F 带着 `NoChanges` 阻断，`verify_expect` 先报 `svn_group_blocked`，journal 都不建。拆成两条：
  `no_svn_commit_when_the_group_has_no_changes`（流程层：报错、服务器 revision 不变、没有 journal）与
  `commit_targets_refuse_an_empty_list`（目标只经 `commit_targets` 产生，空清单报错）。「没起 svn 进程」没有直接观测手段，
  以服务器 revision 不变、journal 不存在为准。
- **计划没写的坑**：`preview_group_commit` 开头 `assert_not_syncing`，锁内调用会被自己挡回。拆出 `preview_inner`，G0 走它。
- **计划没写的坑**：`svn_sync_in::take_over` 对 `Flow` 是穷举 `match`，加了 flow 就编不过；先加了 `GroupCommit` 分支（报
  `svn_group_commit_unfinished`，用例 `other_flows_refuse_a_group_commit_journal`）。其余入口（`_ =>` 落进「更新流程」文案的那些）留给 Task 4。
- **计划没写的坑**：本容器里另外 8 个失败用例与本次改动无关，逐个看过：
  - `svn_sync_in` 的 `a_second_sync_while_one_is_running_is_refused`、`nothing_is_reported_while_an_abort_is_half_done_or_a_sync_is_running`，
    `svn_sync_out::a_held_lock_refuses_the_delivery_and_leaves_no_journal`，`svn_follow::follow_refuses_an_unfinished_journal_and_a_held_lock`：
    同步锁只在 Windows 上有跨进程语义，别的平台恒为 Free；
  - `svn_sync_in::a_property_conflict_above_the_whitelist_still_rolls_back`：svn 1.14.3 自己断言崩溃（`svn_path_compare_paths: Assertion is_canonical`）；
  - `svn_follow::changed_files_with_spaces_and_chinese_names_are_recognised`：容器 locale 不是 UTF-8，`svn add` 转不了中文文件名；
  - `svn_follow::refresh_round_while_stopped_on_a_rebase_conflict_writes_nothing_the_watcher_cares_about`：按 mtime 判断，容器文件系统上不成立；
  - `external_diff::path_escaping_worktree_is_refused`：用例里的 `C:/Windows/win.ini` 在 Linux 上不是绝对路径。
  它们要在用户的 Windows 机器上跑全量确认（Task 7）。
- **计划没写的坑**：改 `blob_export`：把 `export_filtered` 拆出不落盘的 `filtered_bytes`，行为不变（`external_diff` 其余 25 个用例过）。

**为什么这么改是安全的：**

1. **不多交**：G0 在锁内重算整套预检（含 `svn status -u` 与逐文件基线核对），与确认框看到的 HEAD、基线、T 树、F 逐项比，
   任何一项不同或出现阻断都在写 journal 之前拒绝（`expect_mismatch_refuses_before_touching_disk`）。
2. **空目标**：目标只经 `commit_targets` 产生（空清单报错），参数固定 `--depth=empty`、`--` 之后接路径。
   `svn log -v` 断言提交的路径集合恰好是 F（新增文件时加它的新父目录）。
3. **只写 F、不覆盖外部修改**：写 T 前要求检出能还原磁盘字节；写后逐个核对 == T；写回前核对 == T，不等就列进 `notRestored`
   （`external_edit_during_commit_is_not_overwritten`）。所有写入都是同目录临时文件 + 改名，保留权限位。
4. **写前日志**：journal 在第一条 `svn add` 与第一次写文件之前落盘；`svn commit` 之前 phase 推进到 `group-committing`；
   被拒时先退回 `group-writing` 再撤销，撤到一半崩溃重开时走撤销而不是查证。
5. **不误认已提交**：只认 `Committed revision` 与服务器上的 opid revprop（见上面偏离计划第三条）。查不到时 journal 留着，
   不写按组提交记录，跟进照旧按自己的线索走。
6. **崩溃恢复**：G2 之后、`svn commit` 之前、提交之后三个点都模拟过崩溃，恢复后磁盘回到提交前、服务器不会被提交第二次
   （`crash_*` 三条、`commit_whose_answer_was_lost_is_found_by_its_opid`）。
7. **变异检查**：把「写回前核对 == T」去掉、把「按 opid 找提交」改成永远找不到，对应用例都失败，改回后通过。

### Task 3b（2026-12-17）

- **计划的错误：相邻的 S1 → U1 → S2 跟进不会 `Done`。** 计划要求「有钩子、无钩子都 `Done`，分支只剩 U1」。做不到：S 换掉之后
  U1 要重放到「基线 + S1 + S2」上，U1 与 S2 相邻，这是真冲突，任何「不丢改动」的做法都要停下来。实际断言改为：两种都停在冲突框
  （`NeedsManual`）、分支一动不动、U1 还在、记录留着。
- **计划没写的坑：jkk 自己提交不出相邻的形状。** 预检的 L0 把 S2 单独放到基线上就冲突（相邻对 git 来说两个方向都冲突），
  `svn_group_commit.rs::target_conflict_when_s_and_u_touch_adjacent_lines` 已经钉着。所以按组提交之后，U 在 F 上只会是可以干净
  重放的形状；跟进那一侧的 `only` 是兜底：L0 用 merge-tree、F2 ① 核对用 merge-file，两边划冲突块的算法不保证一致。
  相邻的用例因此绕过 L0 手工提交、手写一条记录（与 Task 0 丢改动时的形状一样）。
- **为什么安全（变异检查，强证据）**：把 `only` 换成空表、记录线索照留，两个相邻用例都失败，跟进 `Done` 并把 S1、U1、S2 三个
  都丢了。**连没有钩子的那一例也丢**：记录本身就是一路「早于我的 SVN 提交」的线索，没有 `only` 时它把 U1 也放进了候选。
  所以记录线索与 `only` 必须一起上，不能只加线索。改回后通过。
- **偏离计划：清记录不看「新基线里 revision 是否不早于 rev」，看「还有没有本地分支含着 S 的提交」。** 计划的条件在分支冲突、
  只发布了基线时会把记录清掉，下一次分支跟进就没有它了。改为：跟进收尾时，S 的提交都不在任何本地分支上（被换掉或改写了）的
  记录删掉；还有分支含着（冲突没跟进、在别的 worktree 里检出没移动）的留着；另有 14 天上限（`tsvn_inbox::EVENT_TTL_MS`）。
  查不出来（`for-each-ref --contains` 出错，比如提交已被 gc）按「还含着」，靠上限清。
  用例：`far_apart_*` 清掉、`adjacent_with_hooks_and_events_never_drops_u1` 留着、`record_is_kept_while_another_branch_still_holds_s`
  （`keep` 检出在另一个 worktree，跟进不移动它）留着、`records_older_than_the_ttl_are_pruned_and_unreadable_ones_are_skipped`。
- **计划没写的坑：过期记录不能加限制。** 记录的公共祖先已经在新基线的历史里时（S 早被改写或跟进掉了），这一路跳过，`only` 也不加。
  否则一条过期记录会在之后的跟进里挡住 TortoiseSVN 在同一路径上的正常替换（方向是少换，不丢改动，但会多出冲突）。
  用例 `rewritten_s_is_replayed_not_superseded_and_nothing_is_lost`：提交后 `rebase --force-rebase` 改写分支，跟进照常重放、末端树不变。
- **偏离计划：Local-Only 提交改过记录路径时也挡住之后的提交。** 原设计 Local-Only 不挡（为了「删补丁行再用 TortoiseSVN 提交」），
  但在按组提交的路径上，S 不会动 Local-Only 的补丁行；让之后的 S 照常重放比换掉更稳。
- **为什么没有记录时行为不变**：`only` 为空时 `deny` 为空，`forced`、`blocked` 与原来逐字节相同；`group_record_sources` 没有记录时
  返回空。`svn_follow_hooks` 57/57、`svn_follow` 其余用例照旧通过。
- **环境**：`svn_follow::stat_refresh_after_the_lock_was_deleted_does_not_look_like_a_rename` 本次失败在用例自己的前提断言上
  （「前提：字节变了」，第 2311 行，还没调到跟进）：容器里改写同一文件的 mtime 没变，`update-index --really-refresh` 不改写索引。
  Task 3 跑的那次它是通过的，属时间精度相关的环境问题，留给 Windows 全量确认（Task 7）。

### Task 4（2026-12-17）

- **偏离计划：不在每处 `match flow` 里各写一份文案，改为一个 `unfinished_for(journal, 原错误)`。** 入口处发现 journal 的地方大多
  不 `match flow`，只是 `is_some()` 后报一句「请选择『继续』或『放弃』」（`sync_in_unfinished`），对按组提交是错的指引（它的横幅上
  只有「恢复」）。这些地方改成读出 journal 交给 `unfinished_for`：按组提交的换成 `svn_group_commit_unfinished`，其余原样。
  真正 `match flow` 的两处（`svn_sync_in::take_over`、`svn_sync_out::wrong_flow`）加了 `GroupCommit` 分支，不落进 `_ =>`。
- **覆盖的入口**（用例逐个断言错误码，且 journal 一字不变、之后「恢复」照常可用）：`preview_sync_in`（`run_sync_in` 同一处）、
  `continue_sync`、`abort_sync`、`preview_sync_out`（`run_sync_out` 同一句）、`continue_sync_out`、`abort_sync_out`、`follow`、`follow_auto`、
  `manual_follow`、`resume_follow`、`hold_for_baseline_move`。
- **没改的**：`svn_restore_local_only`、`svn_local_only_edit` 有 journal 时说「请先在顶部横幅上处理」，不点名按钮，对按组提交也对；
  `svn_changelist::flow_in_progress` 对任何 journal 都跳过补挂，已覆盖。
- **为什么安全**：只改报错文案与错误码，判断条件（有 journal 就拒绝）一处没放宽。变异检查：让 `unfinished_for` 永远返回原错误，
  用例在第一个入口（`preview_sync_in`）就失败。

### Task 5–6（2026-12-18）

**偏离计划**

- **没有先写失败测试。** 计划 Step 1 是失败测试；实际先写了实现再补测试。补救：对三处最容易写错的地方做了变异检查，
  测试都能抓住——提交中 Esc 仍关框、晚回来的旧预检盖掉新的、提交成功后在 `running` 放开之前就跟进。
- **`buildGroups` 的「最近」按候选里的位置，不按提交时间。** 后端 `GroupCandidate` 不带时间；候选本来就是
  `svn/base..HEAD` 从旧到新，位置就是新旧。不为排序去改后端命令的返回形状。
- **`describeBlocker` 多返回 `files`**（计划只写了 `{ text, action? }`）：弹框逐条列文件，文件跟着原因走最直接。
- **多了 `stripGroup`、`groupLabel`、`commitBlockedReason`、`expectFromPreview`、`describeOutcome`**：都是弹框里本来
  要写的判断，按 AGENTS.md §7.2 下沉到 engine 单测。
- **流程单独成 `src/components/svnGroupCommitFlow.ts`**，计划把它算在 `RepoTab.tsx` 里。先写在 RepoTab 里，发现
  「提交时占住 `running`、放开之后再跟进」「横幅恢复之后开结果视图、提交成了再跟进」这两段顺序没有任何测试能碰到，
  照 `svnSyncOutFlow.ts` 的结构挪出来，在 node 里测先后（`svnGroupCommitFlow.test.ts`）。
- **跟进的摘要不嵌进结果视图。** 计划写「结果复用 `FollowReportDialog` 的摘要」。实际是提交成了就调现成的
  `handleFollow`，它自己的报告框、冲突框盖在结果视图上（弹框渲染顺序排在它们前面）。嵌进来要把跟进流程拆成
  「返回结局、不弹框」的版本，改动大、与自动跟进的那套刷新纠缠；用户看到的信息是一样的。
- **界面布局与计划的线框不同**（按设计取舍，用户偏好「好用、好看，不被现有代码束缚」）：
  1. 右栏的「检查」排在最前、提交列表与文件清单在后。线框里检查在文件下面，几百个文件时阻断原因要滚很久才看得到，
     按钮旁却写着「先处理上面的问题」（改成「先处理『检查』里的问题」）。
  2. 提交说明钉在右栏下方，不随明细滚：它和提交按钮是一对。
  3. 每条阻断先列 8 个文件，其余「展开其余 N 个」；「先跟进」紧跟原因、排在文件前。
  4. 没有头部图标（不是危险确认框，是一个工作台），`.dlg-*` 在这个框里不缩进。
- **右键入口不进 `useCallback` 依赖**：`handleCommitAction` 在早退之前，跟进流程在早退之后才建出来，经
  `groupCommitRef` 转交（与 `svnFlowRef` 同一做法）。
- **框用 `{ id, request }` 做 key**：横幅「恢复」时框可能正开着，结果视图要重新挂载；关闭只关自己那一个。

**计划的错误**

- 线框把「检查」放在文件之后、主按钮旁写「先处理上面的问题」：在长清单下两者对不上（见上）。
- 计划说 `askConfirm(` 的限制要注意：本框不用原生确认框，没有涉及。

**计划没写的坑**

- `.dialog` 是纵向 flex：grid 写 `max-height` 只限住了 grid 自己，行高仍按内容长，两栏溢出盖到下面的说明上
  （截图里提示文字叠在组列表上）。要 `grid-template-rows: minmax(0, 1fr) auto` 加固定高度（`66vh`，至少 300px），
  行高才跟着容器走、两栏各自滚。布局测试没有抓到这个叠字（它量按钮够不够得着），是截图看出来的。
- 布局场景的预检是异步的：`dialogs.layout.ts` 只等 `.dialog` 出现就开始量。用 `clickFirst` 点一下已选中的组
  （`chooseGroup` 对同一组什么都不做），`thenShows` 等检查结果出来。`thenShows` 的文字要唯一：「先跟进」同时
  出现在原因文案和按钮上，Playwright 严格模式报两个匹配。
- `toErrorMessage` 会在后端错误前面加 `[code]`，组件测试要按正则匹配原文。
- worktree 里没有 `node_modules` 时 `pnpm build` 会落到别处的 `tsc`，报 `baseUrl` 弃用（TS 7）；`pnpm install --frozen-lockfile`
  之后正常。不是代码问题。
- 本机（Linux 容器）没有 Edge：`pnpm test:layout` 写死 `channel: 'msedge'`。用 scratch 里的配置只换浏览器，跑同一套
  `tests/layout`，有头 Chromium（Xvfb 提供显示），不是 headless。Edge 与 Chromium 同内核，但**仍需在 Windows 上跑一次
  `pnpm test:layout`**。

**为什么这么改是安全的**

- 前端不做任何 git / svn 写操作，全部经四个 invoke 进后端；后端在锁内重算预检并与 `expect` 逐项核对
  （Task 3），前端的 `expect` 只是「用户看到了什么」。`json_shapes_match_the_frontend_types` 钉住两边的 JSON 形状，
  serde 属性一改就失败。
- 提交只在 `running` 空闲时发起，占住到命令返回、刷新完再放开；与更新、交付、跟进互斥（与后端锁同向，前端先拦）。
- 提交中框关不掉（Esc、取消都不行），避免用户以为取消了而 `svn commit` 已经发出。
- 横幅「恢复」只在认得出的三个 phase 给按钮；认不出的 phase 不给按钮、说明认不出，不套用更新的「继续 / 放弃」。


### Task 7（2026-12-18）

独立 review（独立 agent，读本日志「偏离计划」之后看 diff）报了 13 条。逐条处理如下；「补记」是 review 指出、此前没写进本日志的偏离。

| # | 级别 | 问题 | 处理 |
|---|---|---|---|
| 1 | 阻断 | spec 记了用户机器上工具的确切版本、「项目自带」的说法、跨语言桥接的名字、项目定义类的写法（§11.1） | 改成通用说法，版本号全删，类定义写法换成占位 `Alpha`。**已推送的两个文档提交（7169237、f0b9000）里仍是原文**：只在当前分支替换；改写历史需要用户单独授权 |
| 2 | 阻断 | 计划要求的用例缺了、偏离没记 | 补用例 `baseline_behind_when_tortoisesvn_updated_the_file_and_follow_has_not_run`；其余补记在下面 |
| 3 | 高 | 写回失败照样删 journal，磁盘停在 T、「恢复」没了 | `NotRestored.retry`；有写回失败的文件时 journal 留着（phase 不变），「恢复」再写；前端此时不跟进、结果视图分两段列。Windows 上改名覆盖只读文件（svn:needs-lock 提交后被设回只读）先去掉目标只读位 |
| 4 | 中 | G0 核对磁盘之后、写 T 之前的几秒里文件被存，改动无声丢失 | `write_targets` 动手前逐个再比原始字节；不一致不写任何文件，`svn_group_changed_on_disk` |
| 5 | 中 | 查证用的路径在服务器上被删，`svn log` 每次 E160013，记录永远卡住 | 查不出时改问工作副本根（`.`） |
| 6 | 中（PLAUSIBLE） | 崩溃后孤儿 `svn commit` 还在跑，「恢复」查不到 opid 就写回 T+U | 判「没提交」之前看工作副本写锁；锁着（或查不了）按「拿不准」处理、什么都不动。只认写锁：`Incomplete` 算进来会卡死（补 update 要先收掉这条记录） |
| 7 | 中低 | 横幅 `group-restoring` 说「已经提交到 SVN」，拿不准的也停在这个阶段 | 文案改成两种都成立的说法 |
| 8 | 低 | 预检没登记后台读 | 加 `svn_lock::background_read`（只在对外入口，锁内 G0 不走） |
| 9 | 低 | 非零退出但 stdout 已有 `Committed revision N` 当成拿不准 | 不论退出码都先读 revision。「退出 0、没有输出」仍归拿不准，恢复时查证会得到「没提交」，未单独处理 |
| 10 | 低 | 撤销登记按提交前快照比，会连用户这期间在 TortoiseSVN 里的 add / rm 一起撤 | **未改**：`svn_stage::unstage` 与交付共用，改它影响交付；留作后续 |
| 11 | 低 | 「答复丢了」的用例没造出真实形态（BASE 已前进） | 新 helper `lose_the_answer`：BASE 回到提交前、磁盘是 T、`svn status` 为 modified |
| 12 | 低 | 不核对 SVN 实际收到的内容 | **未改**，留作后续（G3 期间被改的文件已列在「没写回」里） |
| 13 | 小 | `svn_xml.rs` 插入函数时把 `norm_sep` 的注释挪走了 | 挪回 |

**偏离计划（补记）**

- `GroupCandidate` 多了 `merge`（计划没有）：merge 提交要在列表里显示但不能勾，前端靠它置灰。`time` 去掉已在 Task 1 记过。
- `compute_target` 多一个 `head` 参数，`Target::Tree` 是 `{tip, tree, changes}` 而不是 `{tree, files: Vec<GroupFile>}`：
  候选范围是 `baseline..head`，预检拿 `head` 算一次、锁内 G0 用同一个值，不在函数里各读各的 HEAD；`changes` 只是基线到 T 的
  变化，`head_blob` / `target_blob` 在预检里批量补（`blobs_at`），重放本身不碰 HEAD 树。
- 基线核对的内容比对走 `svn_pristine::cat_base`，没有用计划写的 `svn_base_blobs` 缓存：只查 F（通常几个文件），缓存的
  键（mtime、大小、属性）要整套读，省不了什么；漏一次缓存的后果是放过「revision 相同、内容不同」，这里宁可每次读。
- 计划 Task 2 Step 1 的「Windows 路径纯函数用例」没写：后端没有自己的路径拼接函数（`Path::new(repo).join(rel)`，rel 是
  git 给的正斜杠相对路径，Windows 上 `join` 接受正斜杠）；只差大小写的两个路径来自 `git diff` 的两条记录，代码里没有按
  大小写合并的地方。真正的风险在 Windows 文件系统本身，只能在用户机器上验（见「留给用户机器」）。
- 新增测试缝 `GroupStep::Journaled`（journal 落盘、写 T 之前），给第 4 条的回归用例用。

**计划的错误**

- Task 7 Step 1 的 `cargo test` 在本容器跑不完整：`svn_recheck_wcdb` 引用了 `#[cfg(windows)]` 的 fixture，Linux 上编译失败；
  lib 里 `git_cli::line_session_tests` 两个用例在本容器卡住（`git merge-tree --stdin` 不退出，20 分钟以上）。两处都不是本分支
  改的（`git diff` 为空），按目标逐个跑、跳过这两处，见进度总账。

**计划没写的坑**

- 容器里是 root：改目录权限挡不住写入。模拟「写回失败」改用在临时文件名（`.<name>.mygitclient-<pid>.tmp`）上先建一个目录。
- `svn log -r HEAD:N path@` 在 path 于 HEAD 已删除时报 E160013（review 在 svn 1.14.3 上实测）；对工作副本根查同一范围不受影响。

**为什么这么改是安全的**

- 第 3 条：journal 留着只会让更新、交付、跟进先被「恢复」挡住，不会多写任何东西；「恢复」对每个文件仍按「磁盘 == T 才写回、
  == HEAD 不动、其余不动并列出」，可重复执行。提交记录按 opid 覆盖写，重复写无害。
- 第 4 条：核对在写任何文件之前，失败走 `abandon`；没写过的文件磁盘仍是 HEAD 的原样，`restore_disk` 不动它们；
  被改过的那个列进「没写回」，不会被覆盖。
- 第 5、6 条只影响「恢复」怎么判断；判不准时一律留着记录、什么都不动。
- 三条回归用例都做了变异检查：把对应修复改回去，用例失败；改回来通过。

**留给用户机器（Windows）**

- `pnpm tauri dev`：四个新 invoke 真的通；在临时 fixture 混合仓库上走一遍按组提交、被拒、恢复（计划 Step 2）。
- `pnpm test:layout`（Edge）。
- `cargo clippy --all-targets` 全量（本容器在 `svn_recheck_wcdb` 上编译失败）与 `#[cfg(windows)]` 的用例（含第 3 条的只读位处理）。

### Task 7b（2026-12-20，第二轮独立 review）

`/code-review high` 对整个分支报了 4 条重要问题（另有几条小问题，本轮不处理）。

| # | 问题 | 处理 |
|---|---|---|
| 1 | 「恢复」只在「服务器上查不到」时看工作副本写锁；「查不清」直接写回，「查到了」也直接写回。崩溃后孤儿 `svn commit` 还在发文件时，别的组的改动可能被一起交上去；已提交的，svn 收尾可能把文件又换回 T | 三条路都先看写锁。锁着就什么都不动、journal 留着，新结局 `Waiting { rev }`：查到了提交时把 revision 记进 journal（下次不再查）。原来「查不到 + 锁着」返回 `Unknown`，前端会说「磁盘已恢复原样」，与事实不符，也改成 `Waiting` |
| 2 | 新增文件被父目录的 `svn:ignore` 命中时，`svn status` 报 `ignored`，被当成「基线落后」，「先跟进」永远消不掉 | `ignored` 与 `unversioned` 同样算「还没受控」。实测点名的 `svn add --parents` 照样登记它，提交成功 |
| 3 | 写回用的原始字节（`raw_blob`）是没有 ref 指着的散对象，gc 会清掉 | 写 journal 之前包成 commit 挂到 `refs/mygitclient/group/<opid>`，journal 删掉时一起拆。见下「计划没写的坑」：多数情况下它与 HEAD 的 blob 是同一个对象，只在检出过滤器改字节时才真的会丢 |
| 4 | 写回失败、磁盘停在 T 上时，jkk 里照样能暂存、提交，等于在分支上撤掉别的组的改动 | `SvnGitBackend` 的 stage / discard / commit / checkout / stash_push / stash_apply / stash_pop 在 `assert_not_syncing` 之后再过 `refuse_while_files_at_target`：有按组提交的 journal、且 F 里有文件磁盘还等于 T 时拒绝。磁盘已写回（拿不准但写回了）时放行，断网几小时也能照常提交 |

**偏离计划**

- 新结局 `Waiting`（计划只有 Committed / Rejected / Unknown）：理由见第 1 条。前端 `describeOutcome` 加一支，流程只在 `committed` 时跟进，不用改。
- `vcs/svn.rs` 多了一道守卫（计划没有）：理由见第 4 条。`svn_write_guard.rs` 只查 `assert_not_syncing`，新守卫没有进它的分类表：只有会把磁盘写进 git 或换掉磁盘的七个方法需要，unstage、建删改名分支、stash_drop 不需要。

**计划没写的坑**

- `raw_blob` 通常等于 `head_blob`：`save_raw` 要求「HEAD 按检出过滤器还原 == 磁盘字节」，换行规则是 `* -text` 时检出不改字节，两者是同一个对象，分支上本来就可达。只有某些路径另配了改字节的检出过滤器（例如 `*.cs text eol=crlf`）时才不同。第一版回归用例没配过滤器，去掉修复也照样通过（虚假信心），改成配 `eol=crlf` 之后去掉修复会失败（`cat-file ... bad file`）。
- 改了 `.git/info/attributes` 之后，索引里的 stat 信息过期，`git status` 报 `M`，`git diff` 却为空；`git add` 一次刷新即可。
- Linux 上造 svn 写锁：往 `.svn/wc.db` 的 `WC_LOCK` 表插一行（`wc_id=1, local_dir_relpath='', locked_levels=-1`），`svn status --xml` 显示 `wc-locked="true"`。原来的写锁用例只在 Windows 上靠独占文件造。

**为什么这么改是安全的**

- 第 1 条只会让「恢复」更多地停下不动；停下时 journal 留着，什么都没写，下一次「恢复」照常查。查到的 revision 写进 journal 只是省一次查询，`finish_committed` 本来就可重复执行。
- 第 3 条：钉的 ref 在 journal 写盘之前建好；journal 写失败时立刻拆。拆 ref 失败只记日志：多留一个 `refs/mygitclient/` 下的 ref，graph 不显示它，不影响任何流程。顺序是先删 journal 再拆 ref，反过来的话崩在中间会留下没有依据的 journal。
- 第 4 条只拒绝，不写任何东西；读不了磁盘的文件按「停在 T 上」算，方向是少放行。没有 journal 时只读一次文件是否存在，不起进程。
- 四处修复各做了变异检查：去掉修复，对应用例失败；改回来通过。
