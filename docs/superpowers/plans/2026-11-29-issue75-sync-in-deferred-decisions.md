# 第 75 号 issue：「更新」流程推迟下来的文案、刷新与健壮性问题——实现日志

没有单独的计划文件：issue 正文就是任务清单。来源是
`2026-09-25-svn-phase2c-sync-in-decisions.md`（Task 11 分级表 M1–M6、PR 第 49 条第二轮 review 表第 5 / 8 / 9 条）
与 `2026-10-07-svn-phase3a-sync-out-decisions.md`（里程碑 review Task 8–10 第 8 条）。

## 进度总账

开工前（2026-11-29，master `1bf7277`）逐条读代码核对过，10 条都还在。

| # | 条目 | 状态 | 产出 | 验证（先红后绿） |
|---|---|---|---|---|
| 1 | 外面走完 rebase 后点「放弃」：报错指向「继续」 | ✅ | `abort_sync` + `replayed_outside`，新错误码 `sync_in_rebase_done_outside` | `abort_after_the_rebase_was_finished_outside_points_to_continue`：RED 报 `sync_in_state_changed`「分支 `work` 的位置变了」 |
| 2 | 确认框里执行失败后前端不刷新（A16 接管后又回退时横幅与 SVN 日志是旧的） | ✅ | `svnSyncFlow.ts` 的 `runThenRefresh`，用在 4 处 | vitest 4 条：先 4 红（其中一条一开始假绿，见下），后全绿 |
| 3 | M4：接管之后的复核报错说「没有做任何修改」 | ✅ | `verify_expect` 加 `caught_up` 参数 | 单测 2 条（RED = 编译失败，签名变了） |
| 4 | M5：S8 失败没说下一步 | ✅ | `s8_failed` | Windows 专属 `a_failed_s8_says_what_to_do_next`：RED 停在 `ends_with` 断言 |
| 5 | M1：`drop_wip` 吞掉 `stash store` 失败、解析随语言变的输出 | ✅ | `stash_oids`、`drop_wip_seen`、`dropped_oid`、`put_back_wrongly_dropped` | 单测 2 条 + 集成 `a_drop_that_hit_someone_elses_stash_puts_it_back_and_keeps_ours`；用变异确认（见下） |
| 6 | M2：A17 的删除不是原子的 | ✅ | `with_same_files_lifted` + `put_back_lifted` + `with_put_back` | Windows 专属 `a_lift_that_fails_halfway_puts_back_what_it_already_removed`：RED「已经拿掉的 X 放回来了」left None |
| 7 | M3：空白名单时 A5 断言空转 | ✅ | `dirty_w_files` 开头的守卫，错误码 `sync_empty_whitelist` | 单测 `dirty_w_files_refuses_an_empty_whitelist`：RED 返回了 Ok |
| 8 | M6：「S5 途中断网」测试名不副实 | ✅ | 改名为 `a_server_unreachable_when_s5_starts_returns_to_the_original_branch`，plan Review Focus 3 与 E2E 清单同步 | 改名，不改断言 |
| 9 | 接管路径锁内两次 `svn status -u` | ✅ | `recheck_sync_in_after_catch_up` | 新测试二进制 `svn_sync_in_catch_up_network_budget`：RED left 2 right 1 |
| 10 | `sync_in::take_over` 缺 opid 复核 | ✅ | `same_record` | 单测 `a_record_swapped_while_taking_the_lock_is_refused`（RED = 编译失败）+ `svn_write_guard` 源码断言 |

## 决策条目

### 第 1 条：外面走完 rebase 后放弃

- **偏离 issue**：无。新错误码 `sync_in_rebase_done_outside`，而不是复用 `sync_in_state_changed`：后者的文案固定为「有别的 git 操作动过仓库」，说的不是这件事。前端不按错误码改文案，原样显示。
- **为什么安全**：只加了一个拒绝分支，判定（HEAD 在原分支、离开 `origHead`、新基线是祖先）与 `continue_rebase` 收尾时认的现场一致，只读。基线被挪过时不算这个现场（`new_baseline_oid` 不是祖先），照旧走后面的复核。

### 第 2 条：失败之后也刷新

- **偏离 issue**：issue 只说「A16 接管后又回退」。实际缺口是**确认框里执行的所有路径**都只在成功时刷新：更新、横幅的继续 / 放弃（走确认框时）、手动跟进（两处：确认框，以及跟进冲突框里直接点「手动跟进」）。横幅上不弹框的「继续」（`runOnBanner`）本来就失败也刷新。这几处一起改。
- **偏离 issue**：「清单变了、重新预览」那条出口也刷新了。原注释说靠后端补发的 `repo-changed`，但那个事件只刷图与 git 侧（第二轮 review 第 8 条核实过），接管已经移动了 `svn/base`。
- **计划没写的坑**：手动跟进那条 vitest 一开始是**假绿**。跟进冲突之前流程已经刷新过一次，断言取日志末尾 4 项正好凑上。改成只看手动跟进确认框弹出之后的日志，才红。
- **没改**：跟进冲突框里的「用磁盘」（`svnFollowWithDisk`）失败也不刷新。它属于跟进流程，不在本 issue 范围。
- **为什么安全**：`afterSync` 用 `allSettled`，不抛；`finally` 里等它跑完再把原错误抛回给对话框，错误码与文案不变。

### 第 3 条（M4）：接管之后的复核文案

- `verify_expect` 加了 `caught_up: Option<u64>`；`run_sync_in` 传 `None`，`catch_up` 传 `Some(report.node_rev)`。两种报错（分支 / 基线变了、清单变了）都换成「基线已经按服务器 rN 的原版重录好了，你的文件和分支都还没……」。
- **验证范围**：单测直接调 `verify_expect`。`catch_up` 传 `Some` 这一处接线没有集成测试，因为要造出「重建基线期间分支被挪」的现场，得在 `rebuild_baseline` 里插桩。`sync_in_needs_reconfirm` 在前端会触发重新预览（`needsFreshPreview`），这条文案用户通常看不到。

### 第 4 条（M5）：S8 失败说下一步

- S8 只在 HEAD 在 `svn/base` 上时调 checkout，只对这次 checkout 的报错补一句。下一步是「关掉占着文件的程序之后点『继续』」，因为上一次留下的基线字节由 `settle_checkout_residue` 认出来写回。测试照做了一遍：放开文件后「继续」走到 `Done`，`B.cs` 是分支内容。
- **计划没写的坑**：`from_baseline_ready` 也被手动跟进（`Flow::FollowManual`）用到，所以文案按 flow 分两种。手动跟进的基线早就发布了，不说「基线已经更新到 rN」，按钮说法换成「跟进」。
- **计划没写的坑**：「运行中的更新在 S8 失败」造不出来。占住 S8 要改写的文件，S5 的 `svn update`（临时文件加改名）也会被挡住，流程走不到 S8。测试改用「停在 baseline-ready、HEAD 在基线上」再点「继续」，走的是同一段代码。

### 第 5 条（M1）：`drop_wip`

- **计划的错误**：issue 写的是「依赖未固定 locale 的 git 输出」。实测本机 git（Git for Windows）在 `LANG=zh_CN.UTF-8 LC_ALL=zh_CN.UTF-8` 下 `stash drop` 仍输出英文 `Dropped stash@{0} (<oid>)`，**译文的真实形状没测到**。单测里的全角括号只是举例。依据是 git 源码 `builtin/stash.c` 把这句包在 `_()` 里，会被翻译。
- **做法**：判断「丢错了没有」改成看结果：drop 之后我们那条还在栈里，就是丢错了。不再比对输出文字。丢掉的是哪条，从输出里取唯一一个完整长度的十六进制串，这一项不随语言变；取不到、或不止一个就不猜，报错给出 `git fsck` 找回的办法。`stash store` 失败时照实报，并给出 `git stash store <OID>` 手动命令。原来这里吞掉失败，却仍说「已把误删的那条放回」。
- **偏离 TDD**：实现先于测试写。补救是变异：把 `dropped_oid` 临时换回旧的 `rsplit_once('(')` 解析，`the_dropped_oid_is_read_whatever_the_language` 变红，已还原。竞态集成测试在英文 git 下新旧代码都能过，它钉住的是「丢错就放回、我们那条与钉住的 ref 都保留」这一行为。
- **没测**：`stash store` 失败的分支。drop 与 store 之间插不进东西，测试造不出 store 失败。这条分支靠读代码确认。
- 为了测试造竞态，新增公开函数 `drop_wip_seen`（传入定位用的栈快照）。`drop_wip` 行为不变。

### 第 6 条（M2）：A17 删除改为全有或全无

- 删到一半失败时，先从 HEAD 放回已删的，再报 `stash_lift_failed`，不跑 apply。放回逐个尝试，不在第一个失败处停下；没放回的列进报错（`stash_lift_restore_failed`）。apply 本身失败、放回也失败时，两段说明合进同一条报错，错误码沿用 apply 的。
- 顺手把放回用的 `checkout HEAD -- <p>` 改走 `GIT_LITERAL_PATHSPECS=1`（`LITERAL`）：路径来自 ls-tree，文件名里的 `*`、`?` 不能被当成通配符。
- **为什么安全**：放回的是 HEAD 里原样存着的 blob，三处相同正是 A17 放宽的前提。工具栏的 apply / pop（`stash.rs`）也走这个函数，同样受益。

### 第 7 条（M3）：空白名单

- **计划没写的坑**：`read_config` 的 `validate` 本来就拒绝空白名单，逐条 `normalize_whitelist_entry` 也拒绝 `.`、`./`、空串，所以**生产路径上走不到这条**。只有调用方绕过 `read_config` 自己构造 `SvnConfig` 时才会空转。按纵深防御来修，守卫放在 `dirty_w_files` 里。A5（更新的放弃）、S4、交付的 `force_back_when_w_clean` 三处共用它，一处就都挡住了。

### 第 8 条（M6）：测试改名

- 选了「改名到实际覆盖的范围」，没有改造成真正的「途中断网」。update 换掉一部分文件之后才失败的现场，已由 `a_half_done_update_that_fails_keeps_the_record_instead_of_writing_old_content_back` 用局部 update 加断网造出来，而且按 2026-11-28 的 A5 修订，那种现场的结局是**不回退**，与本条不同。真的在 update 进行中掐断 `file://` 服务器，时序上不确定。
- plan 的 Review Focus 3 那一行加了更正说明；E2E 清单的映射表改了名字。plan 里 Task 7 的代码清单和 2c 决策日志里引用旧名的地方是历史记录，没改。

### 第 9 条：接管时只问一次服务器

- 把 `check_sync_in_uncached` 的网络部分（第 4、5 条）跳过的入口抽成 `recheck_sync_in_after_catch_up(repo, asked)`：本地的几条照常重跑，`target_rev`、`outside_changes` 沿用重建之前锁内那次的结果。冲突与撞名两项也只在那次判过。
- **为什么安全**：重建基线只移动 `svn/base`，不碰工作副本，`svn status -u` 的答案不会因它而变。留下的窗口是：重建期间有人改了一个 git 不管、这次更新又会碰到的文件，确认框里不会列出它。复核到 S5 之间本来就有同样长短的窗口（`svn_sync_check` 撞名那段注释），两者都只有几秒，已写进函数注释。

### 独立 review（`/code-review high`，未提交的整份 diff）

| # | 发现 | 定级 | 处置 |
|---|---|---|---|
| 1 | `drop_wip_seen` 只看「我们那条还在不在」：我们那条在 drop 之前被外部 pop 掉时，删掉的是别人的，却报成功、解钉。旧代码比对输出里的 OID，反而拦得住。同一 OID 被 store 两次时则每次都误报竞态 | important | **已修**：以 `dropped_oid` 认出的 OID 为准，不是我们的就放回；认不出时才退回看结果。`a_drop_after_ours_was_popped_outside_puts_the_other_back`（RED：返回 Ok） |
| 2 | `replayed_outside` 不查基线有没有被挪：外面走完 rebase、基线又被挪走时，「放弃」把用户支到「继续」，「继续」又被 `published_baseline` 拒绝 | important | **已修**：`svn/base` 不等于本次发布的 OID 就不算这个现场。`abort_after_an_outside_rebase_onto_a_moved_baseline_does_not_point_to_continue`（RED：`sync_in_rebase_done_outside`） |
| 3 | 接管之后复核本身的拒绝（git 正忙、工作副本被锁、纳入集合预检）原文说「还没开始、什么都没改」，基线却已重录 | pre_existing | **已修**：`catch_up` 给这些报错补一句前缀，错误码不变（前端按码分流不受影响）。**没有测试**：要在 `rebuild_baseline` 与复核之间插桩 |
| 4 | 空白名单守卫在 S4 报错时不回退，人停在基线分支上 | nit | **不改**：S1 的 `stash_wip` 先拒绝空白名单，流程到不了 S3/S4；「继续」要过 `read_config`，它也拒绝。守卫只为绕过这两处构造配置的调用方 |
| 5 | `s8_failed` 给 `checkout_verified` 的所有报错都补「关掉程序再继续」，包括读 HEAD / 索引失败 | nit | **已修**：只补 `sync_in_checkout_failed` |
| 6 | M2 测试只断言 `is_err()`，更早的无关失败也能让它绿 | nit | **已修**：断言 `stash_lift_failed` 且点名 `Code/Y.cs` |
| 7 | 接管之后 `sync_in_needs_reconfirm` 走不到（复核沿用同一份清单），那条文案分支和它的单测测的是不存在的路径 | nit | **已修**：删掉分支与单测，代码里写明为什么走不到 |
| 8 | `stash_lift_failed` 说「备份原样保留」，工具栏的 pop 也走这里 | nit | **已修**：改为「stash 条目原样保留」 |
| 9 | 失败时等全量刷新完才报错；「清单变了」那条出口刷新后紧接着又重新预览，扫两遍 | nit | **部分修**：清单变了那条出口不刷新（这个码只出在接管之前，什么都没动），vitest 改为断言只刷新一次。其余失败路径仍等刷新完再报错，这是有意的：用户看到错误时横幅已经是新的，与 `runOnBanner` 一致 |

- **计划的错误（本日志自己的）**：第 2 条里「清单变了、重新预览也刷新」的理由写的是「接管可能已经移动了 `svn/base`」。第 9 条改完之后不成立：清单变了只会在接管之前报出。按 review 第 9 条改掉，上面第 2 条的记录以本节为准。

### 第 10 条：`take_over` 的 opid 复核

- 抽成 `same_record(first, now)`：opid 或 flow 变了就报 `sync_in_state_changed`「记录在拿锁的那一瞬间被换掉了」，与交付侧文案一致。phase 往前推进不算变（锁内重读本来就是为了拿最新那份）。
- **验证范围**：拿锁前后两次读之间插不进东西，所以竞态本身没有集成测试。判定用单测覆盖，`svn_write_guard` 断言 `take_over` 调了它（与该文件已有的源码断言同一写法）。
