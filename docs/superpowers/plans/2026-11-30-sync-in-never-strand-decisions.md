# 2026-11-30 sync-in-never-strand 实现日志

计划：[`2026-11-30-sync-in-never-strand.md`](2026-11-30-sync-in-never-strand.md)

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 0 实测 | 完成 | 计划 §2 | 临时仓库手工实测（PowerShell），结论见计划 §2 |
| 1 常开日志 | 完成 | `lib.rs`、`commands/svn_sync.rs`、`svn_journal.rs`、`svn_sync_in.rs`、`svn_sync_check.rs` | `cargo check --all-targets` |
| 2 按路径探测占用 | 完成 | `file_lock.rs`（`held_files`、`list_held`） | `cargo test --lib file_lock` 8/8 |
| 3 事前拦截 | 完成 | `svn_sync_check.rs`（`refuse_files_in_use`、测试接缝） | `tests/svn_sync_in.rs` `a_held_file_the_update_would_replace_is_refused_before_anything_moves` |
| 4 自动 Clean up + 不再误判 | 完成 | `svn_sync_in.rs`（`settle_interrupted_update`、`held_paths_in_svn_error`、`s4_counts_as_modified`、三处调用、文案）、`svn_update_failure.rs` | lib 单测；`cut_off` 两条集成测试 |
| 5 lastError + 状态摘要 | 完成 | `svn_journal.rs`（`LastError`）、`svn_sync_in.rs`（`remember_failure`、`wip_where`）、`commands/svn.rs` | `--test svn_journal`、`--test svn_backend`、`cut_off` |
| 6 前端恢复框 | 完成 | `src/engine/syncRecovery.ts`、`SyncRecoveryDialog.tsx`、`svnSyncFlow.ts`、`BaselineBanner.tsx`、`RepoTab.tsx`、`svnJournal.ts`、layout 场景 | `pnpm build`、`pnpm test` 2180/2180、`pnpm test:layout` 230/230 |
| review 修复 | 完成 | 见下方「独立 review」一节 | 见该节 |
| 7 真实窗口 E2E | 完成 | 无代码产出；结果见下方 Task 7 一节 | `pnpm tauri dev`（worktree 的 `app.exe`，独立 identifier）+ Playwright 走 CDP，五种情况全部符合预期 |

## 决策条目

### Task 0

- **计划没写的坑**：事故报告说「被 Audio（`! L`）拦下」，并推断 Clean up 之后 `incomplete` 还在、所以「放弃」照样被拦。
  实测被占期间只有工作副本根是 `!`，子目录只是 `L`；真正会被 S4 拦下的是被占目录里**所有**被换的文件（显示 `M`）。
  Clean up 之后它们全部干净，只剩根的 `incomplete`，而根不在白名单扫描范围里。所以修复的主力是「先 Clean up 再判断」，
  `incomplete` 放行只覆盖「目录条目本身落进 W 口径」的形状（白名单根是 external 的根，或扩展名为 `*`）。
- **未决 2 定案（不做额外处理）**：集成测试 `abort_after_an_update_cut_off_by_a_held_file_goes_back_once_released`
  实测：放弃之后根目录仍是 incomplete、基线落后，下一次预览报 `sync_in_wc_incomplete`。这时用户已经回到自己的分支，
  不违反规矩；那条错误本来就写明「对哪个目录跑 TortoiseSVN Update，只 Clean up 不够」。不做「放弃时 `svn update -r 基线`」：
  违背 A5，还要联网。
- **未决 1 定案**：服务器删除被「读写删」方式开着的文件时 update 立即成功，事前拦截不查删除。只给读共享的占用
  （Unity 之类）删除会不会失败没有测；失败了由失败路径兜底。

### Task 1 常开日志

- **偏离报告**：报告没有这一项，是用户 2026-11-30 追加的要求（「缺少数据就现在加，后面出问题直接看 log」）。
- **做法**：`tauri-plugin-log` 原来只在 debug 构建里装，release 版的 `log::warn!` 全部丢弃。现在两种构建都装，写
  `app_log_dir()/<产品名>.log`（Windows 上是 `%LOCALAPPDATA%\<identifier>\logs\`），单个 2 MB、滚动保留 5 份、本地时区。
  默认 40 KB 只留一份，一次失败的更新连同 svn 原话就可能把它冲掉。插件 API 按锁定的 2.9.0 源码核对过
  （`max_file_size`、`RotationStrategy::KeepSome`、`TimezoneStrategy::UseLocal`）。
- **记了什么**：三个入口各一条开始 / 结局（结局是用户看到的原话）；每次写 / 删记录一条（阶段时间线）；锁内复核后的
  分支、revision、白名单、扩展名；`svn update` 的退出码、耗时、原话；S4 / 回退判定拦下的条目（`StatusEntry` 全字段）；
  自动 Clean up 的结果；事前拦截与 Clean up 时点名的占用文件和进程。
- **为什么这么改是安全的**：只多写日志，不改任何判断。日志只在用户本机，内容是路径、状态和 svn 原话，不含文件内容。

### Task 3 事前拦截

- **测试接缝（未决 3 定案）**：用线程级开关 `skip_in_use_probe_on_this_thread`，只在 debug 构建里存在。环境变量是
  进程级的，并行跑的其它测试会被波及；`#[doc(hidden)]` 的整套替代入口要复制 `run_sync_in`。
- **查哪些**：`repos-status` 为 `modified` / `replaced`，或远端改了属性的。删除不查（Task 0 实测）。
- **计划没写的坑**：`recheck_sync_in_after_catch_up`（接管之后的复核）沿用第一次的服务器答案、不跑 `status -u`，
  也就不探测；锁内第一次 `check_sync_in` 已经探测过，两者之间只隔一次重建基线。

### Task 4 自动 Clean up + 不再误判

- **偏离报告**：报告让 `abort_sync` 在 `stashing` 到 `baseline-ready` 以及 `rebase` 都先 Clean up。实际只在
  `stashed` 且 `flow == sync_in` 时做：只有这个阶段 S5 可能跑过一半；`stashing` 还没 update，`capturing-baseline`
  之后 update 已经成功，手动跟进从不跑 update。少一处自动写操作，少一处和别的 svn 进程撞车的机会。
- **偏离报告**：`incomplete` 放行加了两个条件：没有写锁、目录属性没改。写锁在时被占目录里的文件是 `M`，必须先
  Clean up 才判断得了；属性改动本来就算。
- **偏离报告**：恢复框主按钮叫「继续」，不叫「重试」。后端所有文案都说「点「继续」」，横幅也叫「继续」，两个名字
  指同一个命令只会让人犹豫。顺手把停在基线上时可能出现的文案里的「顶部横幅上的」去掉（恢复框里没有横幅）。
- **文案**：`back_to_orig` 的「请先确认这些改动……再点「放弃」」是走不通的：备份之后它们仍然不干净，再点照样被拦。
  改成「备份 → TortoiseSVN Revert 这些文件 → 再点「放弃」」，并写明只备份不还原会被同样拦下。
- **计划没写的坑**：被占文件的路径从 svn 原话里取有两种写法。`Can't move '…' to '…'` 装了语言包会被翻译；
  `work item N (file-install <相对路径> …)` 是工作队列的内部格式，不随语言变，但相对的是工作副本根，而
  `associated with` 给的是被占文件所在的目录（实测），拼不出存在的路径时退回仓库根。
- **为什么这么改是安全的**：自动 Clean up 只在根目录有写锁时跑、只用默认选项（不 revert、不删未版本控制 / 忽略的文件），
  调用方都持有同步锁、本次更新刚失败或从失败处接着走；失败不重试、原样报出。Clean up 之后判定照旧逐条做：
  被占期间显示 `M` 的文件装上了服务器内容，`updated_by_svn` 会把它们认出来，走「保留服务器内容回原分支」或
  「只能继续」的既有路径（A5，已经 review 过）。
- **TDD 说明**：两条 `cut_off` 集成测试断言的错误码 `sync_in_files_in_use` 在改动前不存在，旧代码下必然失败；
  没有先单独跑一遍红灯再写实现，这里如实记录。

### Task 5 lastError + 状态摘要

- **偏离报告**：报告要新增只读命令 `svn_sync_wip_summary`。实际把 `onBaseline` / 提交数 / stash 文件数放进已有的
  `svn_sync_state` 返回的 `unfinished.wip`，`lastError` 放进 `unfinished.lastError`：前端本来就在打开仓库、每次同步后
  读它，少一个命令、少一次前后端参数名同步。只加可选字段，命令签名不变。
- **计划没写的坑**：入口返回之后同步锁已经放掉，而只有持锁者能写记录。`remember_failure` 重新拿锁再写；拿不到锁、
  或错误本身就是「记录 / 锁已经在了」（`sync_in_unfinished` 等）时不写，免得把真正的失败原因覆盖掉。

### Task 6 前端恢复框

- **偏离报告**：报告按阶段（`stashing` 到 `baseline-ready`）决定弹不弹。实际按后端读到的真实 HEAD
  （`unfinished.wip.onBaseline`）且 `flow == sync_in`：`stashing`、以及 `stashed` 里还没切走的那一段，HEAD 都还在用户
  的分支上，「工作区是服务器原版」那句话是错的；手动跟进从不切到基线。
- **偏离报告**：锁着（同步进行中）时也弹，不另外判断 `locked`：恢复框的「继续」跑起来时自己就持着锁，框不能中途消失。
- **偏离报告**：恢复框的「继续」「放弃」直接执行，不再叠横幅那层确认框：框本身就是确认，两个出口在框里写明了后果。
  「继续」照旧先过 merge driver。
- **层级**：恢复框排在 RepoTab 其余弹框之前，冲突列表、结局提示、merge driver 的确认都盖在它上面；`useFocusTrap`
  只让最上面那个框收键盘。
- **更新失败时**：`svnSyncFlow` 在 `afterSync` 之后重新问后端一次状态（`d.syncState()` 是渲染时的快照），停在基线上就
  收起确认框交给恢复框，不再留着一个能带旧预览重发的框。
- **计划没写的坑**：`dialogGuards.test.ts` 要求每个框给 `useFocusTrap` 传 Esc 回调。这个框没有关闭出口，传的是显式空回调。

### 独立 review（Opus subagent，只读，2026-12-01）

| 条目 | 结论 | 处理 |
|---|---|---|
| H1 被占文件在 external 里时只查 / 只清主工作副本根，又回到事故形状 | 接受 | `settle_interrupted_update` 对仓库根和 `enumerate_wcs` 的每个工作副本根分别查写锁、分别 `svn cleanup -- <根>`（不用 `--include-externals`，不顺手清别的 external）；补 `an_update_cut_off_inside_an_external_continues_after_release` |
| M1 自动 Clean up 会打破别的 svn 进程正在用的锁 | 接受 | Clean up 之前用 Restart Manager 看 `<根>/.svn/wc.db` 的持有者，有 `svn*` / `TortoiseProc*` 就报 `sync_in_svn_busy` 停下；`TSVNCache.exe` 常驻只读，不算 |
| M2 停在基线上 + 冲突时冲突列表不弹、弹了也被恢复框盖住 | 接受 | 停住时自己记下冲突、收框后照样弹；`handleRecovery` 失败遇冲突也弹；恢复框挪到其余弹框之前；补两条 vitest |
| M3 「继续」先回到分支再失败时，错误写进已卸载的框 | 接受 | `handleRecovery` 失败后重新读状态，不再停在基线上就改走 `reportError`；补 vitest |
| M4 实现日志没跟上 | 接受 | 本节与 Task 6 一节 |
| 低 1 `remember_failure` 不核对 opid | 接受 | 入口开始前读记录的 opid，记录被换成另一次操作的就不写。重新拿锁最多要等后台只读检测 30 s（`BACKGROUND_READ_DRAIN`），平时没有在跑的检测，不等；接受 |
| 低 2 工作队列路径含空格时解析出假路径 | 接受 | 拼出来不存在的路径丢掉，退回「svn 没说清是哪个文件」并附原话；相对基准改用正在清的那个工作副本根 |
| 低 3 「放弃」时 Clean up 失败却叫人点「继续」 | 接受 | 下一步按钮由调用方传入（「继续」/「放弃」） |
| 低 4 只改了自定义属性也会被事前拦截 | 不改 | svn:eol-style / svn:keywords 的改动会重写文件，分不清时宁可多拦；代价是让用户关一个文件 |
| 低 5 `wip_where` 让 `svn_sync_state` 多起最多 3 个 git 进程 | 不改 | 只在有未收尾记录时才起（平时 `unfinished` 为空）；那时界面本来就停在需要这些数字的状态 |
| 低 6 `lib.rs` 注释「release 根本不装」过时 | 接受 | 改成「setup 里它排在这之后」 |
| 低 7 计划写的「update 没换 git 管文件时直接回原分支」没有用例 | 部分 | 无锁的这条路由现有的 `a_server_unreachable_when_s5_starts_returns_to_the_original_branch` 覆盖（`settle` 不起作用、走原回退）。「有锁、Clean up 成功、没换 git 管文件」要在 update 失败与 Clean up 之间恰好松开文件，fixture 里做不成确定性的，没有写 |

### Task 7 真实窗口 E2E（2026-12-01）

做法：scratchpad 里建临时 SVN fixture（与 `hybrid_with_colleague` 同形，白名单 `Code/`、扩展名 `.cs`）；`pnpm tauri dev`
带独立 identifier（不碰安装版和 dev 的配置），核对运行的是 worktree 的 `app.exe`；Playwright `connectOverCDP` 驱动窗口，
用 Node 以「读写删」共享开着文件模拟 Zed。跑完删掉了 fixture 和那个 identifier 的配置、日志目录。

| 情况 | 结果 |
|---|---|
| 1 文件被占时点「更新」 | 预览就报错，点名 `Code/B.cs —— Node.js JavaScript Runtime (PID …)`；分支仍是 `work`，没有记录 |
| 2 预览之后、update 进行中才被占 | 26.9 s 后 update 失败、自动 Clean up 13.2 s 后同样被挡；更新确认框收起，恢复框出现，写明下一步、「分支 work 上没有新提交，1 个没提交的文件在 stash 里」、上次失败原话；未收尾横幅不再出现 |
| 3 重开（reload） | 直接是恢复框 |
| 4 还占着点「继续」→ 松开再点 | 第一次：框不关，显示新原因；第二次：自动 Clean up 0.3 s、update 0.2 s，回到 `work`，`New.cs` 放回，记录删掉 |
| 5 同样现场点「放弃这次更新，回到 work」 | 回到 `work`，`New.cs` 放回，`A.cs` 保留服务器内容，记录删掉 |
| 日志 | `%LOCALAPPDATA%\<identifier>\logs\jkk.log` 里有入口开始 / 结局原话、svn 原话与耗时、Clean up 结果、被占文件 |

- **计划没写的坑**：锁内复核会再探测一次占用，所以「预览之后才打开」的现场必须在 S3 切到 `svn/base` 之后才占文件
  （E2E 脚本轮询 `.git/HEAD`）。这也说明事前拦截在执行时确实又查了一遍。
- **遗留**：第一次跑情况 5 时，恢复框刚撤掉就点「更新」，点击被丢掉了，没有任何反应：上一个流程还在刷新，`exclusive`
  静默忽略了这次点击（既有行为，不是这次引入的）。重跑时点一次就弹出了确认框。没有改。
